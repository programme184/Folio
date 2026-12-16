# Native execution application services

`codex/runs` now owns single-turn stream consumption inside the production
manager callback, concurrently with native acceptance and guarded Stop. Its
shutdown watchdog joins journal cleanup without relying on an interrupt ACK.
The manager fixture uses this source port; public send/run assembly and live
desktop parity remain pending. Its accepted path now connects the source run
to receipt evidence before native turn input, and commits an actual terminal's
lifecycle afterward. See [run ownership contracts](src/codex/runs/README.md).

Production initial and adopted replacement generations now attach the native
fork persistence adapter. The exact started credential identity is revalidated
on a blocking worker before attachment. Its frozen aliases validate legacy and
canonical sources sharing that generation; children receive a canonical pinned
revision before their SDK receipt is offered. Pending children remain fenced
until application adoption. Adapter setup failure joins replacement SDK close.
This completes generation-to-ledger wiring, not the public fork application
policy, child-manager adoption or turn/event APIs. Real CLI switch journeys in
both directions now exercise a durable fork through the replacement runtime.

`codex/connections` now owns whole custom connection requests. Selection/facts,
inventory/check orchestration and isolated probe resources are separate modules.
The API supplies authorization and bounded JSON; settings pointer/session changes
still go through the existing recoverable `Settings` coordinator. Opaque actual
credential evidence is required for a verified save. A configured manager receives
pending intent scheduling inside the owned callback, after its durable changes.
Request work and cleanup survive waiter loss and join service shutdown.

Read-only placeholder projections validate immutable credential revisions and
never acquire an SDK lease or discover models. Historical public snapshots use
a nested whitelist. Real HTTP exercises credential replacement after caller
disconnect and actual CLI compatibility checks against deterministic model peers.
These routes do not supply public turn admission, other providers or live-model
and desktop parity; the independent listener's readiness stays false.

Application orchestration lives here, above session domain/storage and provider
transport/runtime. It never imports Python. The full execution admission API,
event publication, credential selection and per-provider lifecycle are still
being migrated; this package alone does not enable client cutover.

Codex fork services use a real process-owned registry and fork ledger from the
same resolved root. A committed registry effect fsyncs its baseline and keeps
mutations queued through the external effect; immutable reads remain available.
An admitted effect survives caller cancellation and must never recursively await
a mutation/flush/shutdown on that registry. Each external subsystem retains its
own recovery evidence. Call shutdown only after application effects drain.

A transferred SDK receipt alone is not a durable chat. Adoption checks a named
non-staged committed row, active or parked thread identity, and exact provider
scope before resolving the durable orphan. Startup recovery only consumes the
captured startup ledger set and always prefers current committed session ownership.
Native retirement uses an explicit separate recovery-owned SDK generation bound
to one provider identity, with no credential discovery or implicit substitution.
The lazy store-backed resolver now selects verified current/archived credentials
and canonical/legacy hashes under the same owned root, after committed ownership
checks. Its admitted effect owns the configured SDK through retirement and close.
The store now provides recoverable settings mutation. Native application settings
coordination pins old session/thread revisions before pointer replacement and
stages requested runtime fields afterward. Its private application journal spans
the two stores: before pointer commit recovery abandons, afterward it finishes
pending selections. Registry committed workflows preserve one mutation barrier
through durable steps and external effects, remain snapshot-readable, and own
admitted work after caller disappearance. Raw settings writes refuse outstanding
application intent; exact before/after and credential conflicts retain evidence.
Native startup reconciles before request admission without rewriting clean state.
Opaque native compatibility-probe evidence is now bound to exact endpoint/key/model;
`verified_change` rejects altered or incomplete evidence before any store mutation.
Capability persistence now has native key/revision-scoped private ports; their
application catalog/discovery/picker assembly remains pending. Native HTTP
credentials-only evidence can now drive `credential_checked_change`, bound to
the exact Responses/bearer endpoint and key independently of model/tool evidence.
The host task/route adapters, native login/binary reload and full provider/API
assembly remain migration gates; internal idle/registry services are described below.

The provider-independent `receipts` coordinator now coalesces accepted send
callbacks across waiter loss, with compatible private records, opaque native
publication evidence and bounded restart recovery. Its lifecycle gates and
joined shutdown are application ports; public turn/queue assembly remains
pending. See [send acceptance contracts](src/receipts/README.md).

`codex/output` now supplies a Codex-specific native output projector and ordered
journal publication port. It preserves independently exposed thinking channels,
live anchors, native message phases and structured tool lifecycles. Its actual
isolated SDK/loopback journey stores a native answer unchanged through the
production manager lease and real journal. This is not public turn admission,
desktop/live-model or Claude acceptance. See [output contracts and remaining
assembly](src/codex/output/README.md).

`codex/handoff` now separates coordination, publication and startup recovery.
`Handoff::commit_released` is an internal port after the caller holds lifecycle
ownership and has verified/released the native writer. It is not SDK idle proof
or a public patch endpoint. Domain preparation captures only managed before/after
fields and native identity/goal anchors; unrelated history/title data is not
copied into the private checkpoint. Publication uses a dedicated private intent,
durable decision, binding CAS, durable session command and final marker retirement.
Prepared recovery abandons; committed recovery finishes, including model-only
changes whose binding bytes are identical. Exact context/preimage conflicts keep
the marker and foreign bytes. Unrelated row edits survive. Caller loss after
admission does not abandon the workflow. Outstanding descendant restoration and
observed busy/goal conditions block publication.

The registry's checked workflow evaluates fast immutable preflight under its
mutation barrier before forcing baseline publication. Refusal/defer does not
rewrite a clean loaded file; successful checks retain the existing durable
baseline and cancellation-owned barrier. Ordinary committed workflow semantics
are unchanged. `agentsd` reconciles handoff before settings/forks/listening, and
the maintained legacy host refuses its marker even without a native wheel.

`codex_handoff_driver` exercises isolated state/process crashes at intent,
decision, binding, session and retirement, cancellation, equal bindings, Forget,
conflicts, legacy root permissions and real authenticated startup recovery.
`manual_native_codex_inspection.py --handoff-driver ...` joins actual SDK writer
release to native session/binding commit, then configures the replacement SDK
from Rust store resolution rather than projecting keys through Python. The old
SDK's unrelated busy turn continues on its original endpoint. Models are stubs.
Automatic borrower/alias/goal admission,
public events/API/UI, live content parity and update/performance gates remain.

Startup ownership reconciliation scans session rows once and shares one durable
registry baseline. Each metadata acknowledgement retains its own recoverable
transaction. SDK cleanup runs only over the captured startup set, uses a separate
explicit recovery-owned process and never consumes new in-flight forks. The
current registry-wide effect barrier is for startup/recovery and brief durable
handoffs; live per-thread admission/concurrency and batching performance still
need acceptance before application cutover.

A positive delete acknowledgement may contain unknown object fields. A native
0.177.1 recovery process can also report exact `-32600` / `no rollout found for
thread id <exact-id>` with no error data after a prior SDK delete/local-ack crash
window. Only that verified absence contract is treated as a satisfied retirement;
other error shapes retain the ledger. Successful deletions are remembered within
the recovery generation so an acknowledgement-only retry does not repeat the RPC.
Older/new SDK absence contracts remain separate compatibility gates.

`codex_fork_driver` is fixture-only: it exercises real registry and SDK transport
boundaries, including deliberate remote-delete-before-local-ack exits. Its raw
fault operation is not an application API. The real-CLI manual harness uses a
loopback deterministic model stub; it does not validate the desktop, native
thinking/content parity, complete fork policy/goal preparation or settings UI. In production assembly, verified policy/goal admission must finish
before a non-staged committed row is eligible for adoption.

The archived-credential manual check additionally runs actual model turns through
two local stubs before/after replacing saved settings. It verifies original
endpoint/key routing, recovery from a different current profile and rejected
cleanup after Forget. The synthetic normal login file and parent history bytes
remain unchanged; this is not live account, settings UI or provider parity.

The credential manual harness now routes save/replacement/Forget through the
native private-store writer before reopening its owned application instance.
That earlier journey verifies write/read/SDK boundaries under isolation; by
itself it does not accept settings changes during turns/goals or settings UI.

`codex_settings_driver` exercises owned application commits and forced process
exits; it refuses unmarked state. `manual_native_codex_settings_application.py`
additionally holds an actual native Codex turn at a gated loopback model response,
then performs native application replacement/Forget. Both admitted turns complete
on the original endpoint/key with active session identity preserved and pending
selections durable. This accepts the busy-owner/persistence boundary only; SDK
idle release/rebind, goal/descendant authority, live model content and the
desktop's settings journey remain separate acceptance gates.

The provider now supplies native paged ownership/descendant metadata, permission
profiles, turn history, terminal lifecycle and archive/unarchive primitives.
An isolated actual SDK journey verifies writer retention after unsubscribe,
explicit release/restoration retaining history bytes and a paused goal, and a
second SDK generation continuing that thread through another loopback endpoint
while an observed busy turn keeps the first generation/endpoint alive.
The writer service below now supplies durable descendant recovery; live
borrower/goal admission and the joined lifecycle still require coordinated
ownership before public API/UI cutover.

`codex/writers` separates bounded operation ownership, state/CAS publication,
SDK proofs, ordered tree replay and workflow coordination. Caller admission must
hold the chat lifecycle, verify idleness/native credential scope, and retire any
old SDK generation before replacement recovery. RPCs do not hold the registry
mutation barrier. Per-chat admission excludes duplicate jobs; admitted restoration
survives caller cancellation/loss and is joined before registry shutdown.

Positive-only legacy markers support per-thread recovery and strict native
rejection fallback: exact relationship/identity, terminal turn and existing
canonical unarchived rollout. Transport failure never establishes restoration.
A failed parent response retains all affected markers even when a child succeeds.
Native 0.177.1 unarchive recursively restores the subtree, including descendants
archived before the handoff. When negative selections exist, the service captures
both native lists and proven ancestry, then durably publishes the exact original
states before archive. Whole-tree replay applies ancestors before descendants,
including mixed archived-parent/unarchived-grandchild states. It clears both
markers atomically only after every step succeeds. Archive rejection fallback
requires an exact archived rollout and no loaded native writer. Corrupt ancestry,
identity/CAS conflicts and incomplete proofs keep recovery evidence. The maintained
Python host refuses these newer tree checkpoints rather than consuming only their
positive subset; signed old-install compatibility remains unaccepted.

`test_native_codex_writers.py` crosses real stdio, registry and process boundaries,
including caller loss, interrupted replay, concurrent edits and negative proof
failures. `manual_native_codex_writers.py` uses actual Codex 0.177.1 native children
and deterministic model endpoints: parent/child file bytes and a paused goal
survive, an originally archived child stays archived, and a second use succeeds.
Forced host exits at prepare/archive/restore retain the tree for a replacement
SDK. The harness explicitly verifies/retires its old isolated SDK; this does not
accept automatic host-crash generation supervision, public app/UI or live content
parity. No installed application is operated by these harnesses.

`codex/idle` joins admission, durable-root/native-child ownership and the live
workflow rather than accepting a caller-provided idle boolean. Its generation
factory resolves authenticated current/archived scopes before SDK spawn, freezes
canonical/legacy aliases and excludes protected environment keys from child tools.
Configuration includes the host's actual default backend. Matching process-owned
roots are required. The native runtime port requires a live same-generation
borrower lease; the host still needs to route every task/control through it.
Per-chat reservations fence new relevant/unknown work while known unrelated chats
continue. Caller exemption applies only to its own request lease. Success detaches
the chat from the old generation; an existing exempt caller cannot reuse that
runtime after release. Distinct durable roots aliasing one native thread defer.

The owned workflow checks durable native identity and exact old binding without
reopening a live generation's revoked secrets. It queries native loaded threads,
goals and terminals under the maintained bounded metadata deadlines, rechecks
receive-order native work after awaits, then joins unsubscribe, writer restoration
and recoverable binding/session publication. Concurrent identity changes prevent
publication; cancellation of the original caller does not abandon admitted work.
Transport, metadata or proof failures retain the original binding/pending state.
Native protocol rejections are accepted as unsupported goal/terminal metadata
only for the maintained exact error codes.

The transport now exposes secret-free pending/inbound/ambiguous scopes and an
activity watch. A delivered request whose waiter vanished remains ambiguous until
its actual response or generation closure; it consumes bounded pending capacity.
Queued/denied unsent work does not create that evidence. Lease completion and
native activity provide event wakeups without a polling timer. The internal manager registry below now consumes these wakeups. Task/control
adapters and public event/API assembly still require migration; exposing watch
receivers alone did not complete that work.

Actual isolated Codex 0.177.1 journeys use the production generation factory,
real SDK/native goal and terminal checks, Rust writer recovery and binding commit,
then Rust store-resolved replacement startup/turns. Ordinary, legacy-binding and
revoked-old-key custom endpoint changes retain the same native history/paused goal;
an unrelated busy turn completes on its original SDK and endpoint. Model peers,
credentials and prompts are synthetic, not live-model/native-client parity.

Native 0.177.1
[`load_for_resume`](https://github.com/openai/codex/blob/rust-v0.177.1/codex-rs/app-server/src/config_manager.rs)
rejects changing a saved provider ID. `start_reconfigured_handoff` now uses a
native-ID-preserving candidate: SDK metadata establishes the saved ID and normal
configuration; a separate authenticated SDK starts with that same ID but no
loaded thread. Native config/account proof precedes writer release. The bounded
candidate stays owned through durable commit and caller cancellation, then
transfers explicitly through `take_prepared_target`/`adopt_target`. Adoption
checks the committed thread binding, and runtime thread start/resume/fork refuse
an explicit different provider ID. Shutdown joins all retained candidates.
`start_for_thread` reconstructs a route from native metadata and the committed
binding when no candidate survives. Automatic host-crash supervision is separate.

The initial route supports pinned 0.177.1, saved `openai` or unconflicted
`agentsdock_custom`, and the normal default OpenAI route. Custom destinations
retain saved `openai` via native base URL and ephemeral in-memory API-key login;
returning to normal OpenAI under the saved app-owned ID projects native
configurable provider metadata while preserving normal authentication. It never
rewrites native history/SQLite, copies transcripts, creates a replacement thread,
or persists a custom login. Existing saved-ID definitions are refused instead
of deep-merging foreign auth/headers. Runtime-only builtin metadata options
cannot be expressed in a configurable alias; complete live-content/native-client
parity and other account/provider/profile configurations remain unaccepted.

Candidate credentials/scope are rechecked before unsubscribe and atomically under
the binding publication guard. Changed pending/native identity cannot commit a
stale route. Forget alone remains a removed custom selection; an explicit normal
selection is required. The unconfigured `start_handoff` port retains its earlier
cross-kind compatibility refusal.

`manual_native_codex_routes.py` runs both directions through actual SDK 0.177.1
with synthetic loopback model peers. Successful native `update_plan` results,
original messages, paused goal and unchanged history survive; normal auth/config
bytes stay unchanged while an old-generation unrelated turn completes. Scenarios
exercise cancellation after candidate startup, changed pending/credential,
foreign definitions, rejected explicit-ID overrides and cold reconstruction
following explicit joined candidate retirement. These are SDK/application-service
checks, not public app/UI or live-model acceptance. Host authentication/binary reload, complete route/task adapters, other providers/
features, signed upgrades and whole-service performance remain active migration
work. The internal registry/drain now lives in the manager below.


`codex/manager` owns generation registration, creation coalescing, durable-root
indexing, lifecycle gates, task leases, handoff/adoption, event-driven drain and
shutdown in separate modules. It indexes exact endpoint/key/model/revision with
an opaque, non-Debug/non-serializable identity; a matching credential revision
alone cannot reuse an SDK whose actual credentials differ. New chat assignment
revalidates revocation before using the cache and again atomically at assignment.
The SDK startup snapshot must match that exact cache identity. Already-owned tasks retain
their immutable generation after Forget. Verified canonical/legacy and unpinned
binding aliases share a generation only after private-store resolution.

The manager checks native root aliases through an off-thread index cached by
registry revision; another committed chat cannot acquire the same native root.
Per-chat lifecycle gates serialize manager selection and handoff, without holding
the manager map over native I/O. Startup is bounded/coalesced and host-owned after
caller loss. Leases cover the select-before-RPC gap. Creation acknowledgement
requires the exact registered generation, a loaded native thread and its already
durable binding; it cannot acknowledge an arbitrary identity replacement.
This retained-owner acknowledgement reads binding authority without reopening
secrets. Forget between SDK creation and durable application adoption therefore
does not reject already-admitted work; another owner still needs fresh credential
admission. A real isolated CLI/loopback-model race exercises this distinction.

`start_with_thread` now composes durable first-thread preparation with the whole
leased task callback. Per-chat gates serialize creation, without holding the
registry mutation barrier over SDK I/O. A durable pre-request fence prevents
replay after unknown delivery or process loss. Definite rejection clears it;
unknown outcomes still require explicit recovery. Successful creation publishes
the generation's canonical binding/recovery reference, commits session identity
and backend lock, resolves adoption and acknowledges the manager owner before
calling the adapter. Independent metadata/pending choices survive the commit;
changed policy/identity fails closed. Shutdown joins already-admitted creation
and publication even after waiter loss. A real isolated CLI/loopback journey
completes a turn and resumes the same identity after restart. Public turn
authorization, provider timeline publication and desktop acceptance remain
pending; the callback must implement the full native turn/control/event lifetime.

A coalesced pending queue listens to native activity and borrower settlement,
not a retry timer. Managed-state/work fingerprints suppress metadata-error
feedback; monotonic intent identities prevent an older attempt from settling a
newer accepted save. The host must schedule after durable pending/goal/session
changes. Applied handoff adopts its candidate into routing while unrelated chats
continue on the old SDK. New normal chats can still share that original normal
generation. Unused eviction fences admission before joined close. Accepted
retirement remains manager-owned after waiter loss, attempts all selected closes
and is joined by shutdown. Shutdown fences
all clones immediately and retains an owned cleanup worker when waiters vanish.

The marked driver and seventeen focused manager lifecycle cases cross real stdio,
private storage and process boundaries. Actual native 0.177.1
journeys exercise both routing directions through this manager, shared original
SDK, borrower-triggered automatic handoff, native message/tool/goal/history
retention, unchanged normal auth/config, unrelated busy completion and revoked
key denial to new owners. Model peers/credentials are synthetic.

This remains an internal service, with trusted task adapters responsible for
retaining each lease through native turns/callback/control lifetimes. The
`start_owned` port now admits a whole callback only after acquiring its lease;
the manager retains and joins the callback after waiter loss, including during
shutdown. An adapter must put the complete turn/event/control lifetime inside
that callback before exposing it to public routes. Complete
adapter mapping (including durable child-session adoption), UI events/authorization, login/binary reload, host-crash
supervision and legacy normal threads without an explicit private binding remain
unaccepted. SDK route/version/content limitations from the bridge still apply;
background-terminal-only external changes without a managed lease need their own
verified wakeup path. Public app/online provider acceptance, other providers,
full-service performance and signed upgrade/rollback are still required.
