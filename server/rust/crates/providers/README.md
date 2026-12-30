# Native provider infrastructure

`codex/` implements one generation of the local Codex app-server stdio
transport, without linking Python or discovering user credentials. The
application supplies the executable, working directory, complete environment,
configuration, secrets to redact and explicit approval routing. The process
starts once per `Client::start`; it is never silently replaced or replayed.

- `config`: explicit environment, executable, limits and initialization data.
- `client`: bounded admission and one-generation startup/shutdown.
- `handles`: request cancellation, notification subscriptions and explicit
  generation-bound server-request replies.
- `io`: one ordered pipe writer, independent stdout dispatch and stderr drain.
- `state`: per-request delivery evidence, terminal errors, immutable shared
  notifications, sequence watermarks and scoped subscription lifetimes.
- `wire`: bounded frames, strict JSON values, scopes and least-privileged
  default interactive responses.
- `process`: Unix session/process-group ownership, signal-driven exit
  observation without reaping before group termination, and bounded shutdown.
- `windows_process`: starts the child suspended, assigns it to a dedicated
  kill-on-close Job Object, then resumes its primary thread. Cancellation,
  normal exit and owner loss release the job and terminate descendants.
- `runtime`: one-generation thread/load/name ownership, provisional/retained
  turns, guarded control and continuation, unsubscribe fences and native goals.
- `runtime/forks`: bounded per-source operations, receive-order observations,
  cancellation/adoption receipts and joined cleanup workers; async persistence
  port keeps filesystem effects off the pipe reader and Tokio workers.
- `runtime/inspection`: native loaded/descendant ownership, turn history,
  permission profiles and background terminals, with separate paging, thread,
  permissions and terminal modules; explicit archive/unarchive primitives.
- `persistence`: exact provider-generation binding, descriptor-rooted legacy
  orphan ledger, ordered journal effects and roll-forward recovery.
- `credentials`: private current/archived selection, connection-epoch revocation,
  legacy binding verification, secret-isolated SDK configuration and recoverable
  settings retention/save/reset transactions.
- `credentials/routing`: native saved-ID snapshot, secret-isolated route configuration,
  joined candidate startup/account verification and opaque publication/adoption proof.
- `catalog`: key-free isolation overrides, native schema gates and offline model
  metadata preparation, separate from endpoint discovery/compatibility checks.

The crate-level `command` module runs bounded one-shot provider utilities with a
complete explicit environment. Each admitted job retains its own fresh process
group through cancellation, timeout, output overflow and cleanup. Completion
receipts and runner shutdown join owned cleanup; shutdown fences every clone and
also joins work whose original caller disappeared. Both output streams are
bounded independently; raw output is absent from errors and Debug. Native
transport and one-shot commands share the same signal-before-reap cleanup, so an
unreaped leader reserves the PID/PGID through TERM/KILL. Probe/catalog jobs may
request private generated files without changing ordinary SDK tool permissions.

Inspection keeps native page/entry order and unknown fields. The ancestor query
uses the native relationship/state database and explicit subagent source kinds;
it does not reconstruct descendants from visible transcripts. Repeated or invalid
cursors fail closed. Loaded ownership forbids an empty next cursor, while other
metadata helpers retain the maintained empty-cursor behavior. Observations become
negative fork evidence immediately, even if a later page fails. Permission flags,
terminal metrics/receipts and turn-list filtering match the maintained client.
Parsed page/turn arrays move into results without deep-copying nested entries.

Archive is distinct from unsubscribe. The low-level primitive does not establish
idle admission, restore descendants or change credential bindings. Its local
loading update is tied to the observed load identity and current turn, so a late
archive receipt cannot erase a later resume/owner. The application must verify
borrowers, goals and terminals and persist restoration before releasing a writer.
The execution package now provides durable writer-tree restoration; complete
idle/alias/goal admission and API/UI assembly remain pending. Archived descendant
queries are explicit; the original unarchived helper keeps its wire contract.

`test_native_codex_inspection.py` compares these helpers with the maintained
client over a real stdio peer. `manual_native_codex_inspection.py` additionally
uses actual isolated Codex, a bounded native background command and two
deterministic loopback model endpoints. It checks terminal lifecycle, metadata,
unsubscribe retaining a native writer, archive/unarchive retaining native history
bytes and a paused goal, then continuing the same thread at the replacement
endpoint while another observed busy turn keeps the old SDK and endpoint.
Linux checks also observe the generated command's PID/start identity and its
termination, independently of the native acknowledgement. The terminal fixture
explicitly uses a disposable unsandboxed thread;
it does not accept sandbox-policy parity, descendant restoration, application
handoff transactions, live model content or the desktop workflow.

`catalog::Workspace` requires an explicit absolute, empty private directory owned
by the caller. Keep it until tracked command cleanup finishes; do not substitute
an installed home or a live application's state. Offline children receive only
allowlisted platform variables and a fresh HOME/CODEX_HOME/TMP directory. Native
schema reads are descriptor-rooted and bounded at 20 MiB; command stdout/stderr
are each capped at 1 MiB. Catalog policy retains native instructions/tools and
unknown fields while clearing reasoning defaults, rejects duplicate normalized
model identities and accepts 1–512 models. Generated catalog publication is
private and atomic. These models do not establish endpoint availability,
credentials, supported reasoning parameters or a selected default model.

`catalog_driver` exercises these policies and owned offline utilities.
`manual_native_codex_catalog.py` compares the actual isolated CLI schema gates and
complete corrected catalog with the maintained Python helpers. This does not
send a model request or accept the full connection probe/settings UI. Native
probe public API integration and the SDK idle handoff remain separate migration work.

`probe` now owns the native single-attempt compatibility check in separate
configuration/resource, tool-callback, turn, policy, report and fixed-prompt
modules. It verifies the native schema/catalog, effective isolated credentials
and ephemeral thread before testing update_plan, one exact empty ping and a
follow-up token response. The optional summary check records supported,
unsupported or inconclusive evidence without invalidating completed basic checks.
The total deadline is 45 seconds, with a 10-second optional summary window;
native HTTP/stream retries are disabled for this explicit check.

Probe and command admission share `owned` cancellation/shutdown tracking. Probe
resources retain catalog/opening task handles before awaiting them, so cancellation
joins in-progress metadata work and SDK initialization before releasing ownership.
Use cancel-and-wait or service shutdown and retain the caller-owned empty private
workspace until operation completion. SDK CODEX_HOME, temporary files, SQLite and
logs stay isolated. Ordinary HOME/TLS configuration is preserved like the
maintained path; chat/run/terminal authority, unrelated Codex/OpenAI credentials and
proxies are removed. Callback routing accepts only one ping for its exact owned
thread and declines unknown interactive requests using the native default.

Public reports contain fixed status messages and observed check flags, never raw
upstream errors or callback tokens. An opaque non-serializable report can verify
only its exact endpoint/key/model. The execution settings coordinator can consume
that evidence for a verified write; changing the tuple or supplying incomplete
evidence cannot mutate settings. Credentials-only checks and endpoint discovery
have separate native ports in the crate-level `endpoint` module.

`credentials/capabilities` separates subjects, policy/projection, catalog and
summary persistence, codec and private cache ownership. Store clones share
ephemeral observations; a new store/restart reloads only saved choices/efforts
and explicit summary evidence. Basic compatibility remains process-local.
Subjects bind normalized endpoint/key and, for durable records, an actual
credential revision; model overrides retain that credential scope. Original
credentials must still resolve before reading/updating display metadata, and
cached records retain their key identity even if a revision file is substituted.

Native probe reports are consumed as opaque evidence, including negative checks.
Discovery ingestion accepts prepared adapter results; it is not a public request
body parser or permission grant. Summary observations are persisted only for saved
revisions, with the legacy 512-model insertion/update/eviction order. Catalog
refresh does not erase summary evidence without an explicit denial. Native reads
and writes retain legacy filenames/envelopes, 300-second TTL, optional fail-soft
behavior and private atomic publication under the process/writer fence. The
384-KiB catalog and 192-KiB summary limits include Python-compatible ASCII JSON
encoding. An ordered-member decoder retains literal keys and duplicate-member
semantics without enabling serde private RawValue tokens. Runtime effort is
limited to discovered choices; summary requires explicit model-specific evidence.

`capabilities_driver` provides isolated differential contracts.
`manual_native_codex_capabilities.py` additionally runs the actual isolated SDK
probe, records native evidence, restarts a real process and reads the native
files with the maintained Python reader. The workflow now obtains its inventory
through actual native HTTP discovery. Credentials remain unchanged. Settings/
picker UI and idle SDK handoff are pending; component checks do not accept them.

`endpoint` separates explicit targets/authentication, discovery, affirmative
capability metadata, credential evidence, HTTP transport and byte decoding.
It supports Responses/chat-completions and Anthropic inventories/key checks;
Gemini and Cursor retain their separate maintained adapters pending migration.
Only validated explicit selections supply keys. There is no environment proxy,
redirect, retry, cookie jar or idle connection pool. TLS uses the pinned Rustls/
WebPKI roots. Sensitive headers and opaque report Debug are redacted. Transport
configuration follows the [Reqwest builder contract](https://docs.rs/reqwest/0.12.28/reqwest/struct.ClientBuilder.html).

Discovery retains a 10-second total deadline, three-second connect/read limits,
five pages, 8 MiB decoded total bytes, 2,000 examined entries per page and 512
models. Pagination stays on the original endpoint; next links never carry
credentials elsewhere. Router-specific routes remain distinct from general
inventories. Authentication failures erase partial results; other failures keep
partial choices. Unknown IDs remain usable unless affirmative metadata excludes
them. Native model metadata is not an endpoint fallback or default selection.

Key checks retain their 20-second total and 10-second connect/read limits,
2 MiB decoded body cap and explicit error statuses. General catalogs must also
reject the anonymous control request; OpenRouter uses its private key route.
Opaque key evidence permits `credential_checked_change` only for the exact
Responses/bearer endpoint and key. It does not establish model/tool compatibility.
Cancellation, caller loss and service shutdown retain joined task ownership;
observed incomplete HTTP readers close their sockets before completion.

The endpoint byte adapter accepts UTF-8/16/32 BOM/detection and non-finite
metadata without enabling unsafe serde private tokens. The strict native codec
still has a 128-depth bound and rejects lone surrogates; equivalence for those
legacy permissive inputs remains an API cutover gate. Native HTTP differentials
and actual SDK/persistence journeys do not establish live-model, public API/UI
acceptance or whole-service performance improvement.

`manual_native_codex_probe.py` compares complete public reports and request counts
with the maintained Python implementation using the actual isolated CLI and
deterministic loopback model peers. `manual_native_codex_probe_lifecycle.py`
additionally checks observed model-phase cancellation/caller loss, summary/overall
deadlines and native verified settings writes. These do not accept live provider
content, the application's public transport/settings UI, or idle SDK handoff.

Queued handles dropped before the write boundary send nothing. A write that may
have crossed that boundary is marked `PossiblySent`; a timed-out reply is never
automatically retried. A partial/write-timeout failure retires its generation,
except account/status requests retain ownership of their complete frames after
the caller's deadline so a refresh cannot terminate unrelated live threads.
Later writes retain bounded admission; explicit close still retires the process.
Application control guards run synchronously at the writer boundary. Explicit
upstream rejection is distinct from ambiguous delivery. Notification overload
ends the affected subscription with an error rather than dropping text silently;
another thread's stream is not stalled. Turn completion closes turn subscriptions
after the terminal notification; thread subscriptions retain follow-up turns.

Authentication notifications are excluded from ordinary event subscriptions.
Authentication admission suppresses and clears unstructured diagnostics; known
secret values are redacted in structured incoming values. Unknown callbacks
are declined, and unanswered forwarded callbacks fall back to the maintained
least-privileged responses. Resolution invalidates a callback at the actual
write boundary. Duplicate live request IDs fail the connection closed.

`runtime` splits metadata/protocol checks, thread operations, turn admission and
streams, steer/interrupt control, subagent continuation, goals and unsubscribe
into separate modules. Domain observation runs synchronously in native stdout
order before event dispatch, outside the transport's state lock. Late receipts
cannot resurrect a completed turn or replace a newer native follow-up; initial
and current turn identities stay distinct. Retained streams own the thread
between native turns without reporting execution while completed. Control
watermarks do not wait for a stream consumer's receive lock. Old unsubscribe
responses retire only their observed owner/subscriptions, preserving successors.

Keep `TurnStart` while awaiting `accept`; a cancelled/ambiguous delivered start
can be reconciled through `turn()` or `Runtime::owned_turn()` without replay.
Dropping queued admission cancels its RPC before releasing the owner. Completed
unclaimed turns release bounded admission; explicit close releases retained
owners. The last domain owner retires its generation even if a transport clone
remains. Goal patches distinguish omitted/null/integer fields and validate the
native receipt without clipping counters or projecting away unknown fields.
Thread creation/resume merge verified native shell-environment exclusions with
the application's protected keys; that is not credential/permission selection.

`start_persistent_thread` requires the attached generation persistence port and
rejects ephemeral creation. It returns only after publishing the binding and
pending recovery reference. The application must retain the task across caller
loss, commit the session owner and resolve adoption before starting a turn. The
execution manager now supplies this orchestration, with a durable pre-request
fence for unknown outcomes. Raw `start_thread` remains a protocol primitive;
neither method grants public request or permission authority. Creation rejects
known/concurrently claimed receipt identities without deleting their history.

This is **not the complete Codex provider adapter**. The supported host still
uses `codex_app_server.py`. Runtime connection/credential selection,
account-usage/application callbacks, persisted session/thread bindings and fork
recovery handoff, descendant/profile enumeration, review/background terminals,
guarded developer notices, event publication, permissions, crash recovery and
the full provider manager still need native application integration. Approval
forwarding itself does not establish authorization. No public HTTP API or
desktop cutover is enabled, and full Codex/Claude output parity is not accepted.
Application shutdown must await `close` while its Tokio runtime remains alive;
process-wide crash/orphan-registry recovery still belongs to the pending
application lifecycle integration.
The JSON codec's depth/Unicode and integer-ID policies also require supported
native-version acceptance before production cutover.

Run the real-subprocess contract suite with:

```sh
cargo test --manifest-path server/rust/Cargo.toml --locked \
  -p agentsdock-providers --features fixture-tools
```

`fixture-tools` builds `native-codex-fixture` and the
`codex_transport_driver` example for test contracts only. Neither is a default
service command. The Python differential tests use the same actual Rust peer
for both clients; its synthetic notifications prove transport ordering, not
provider reasoning/content parity. `manual_native_codex_transport.py` requires
explicit driver/Codex executable paths, creates an isolated native home and
never sends a model turn. It compares exact configuration receipts and warmed
round trips, alternating runtime order. Keep cold startup, transport-only
measurements and whole-service/provider latency claims distinct.

`codex_runtime_driver` and `test_native_codex_runtime.py` compare the typed native
operations with the maintained Python client using the same real Rust peer.
Their synthetic reasoning/turn frames verify wire order and ownership only.
`manual_native_codex_runtime.py` uses a separate real native home: it verifies
upstream rejection of goals on ephemeral threads, then paused-goal set/get,
restart persistence, clear and unsubscribe on a disposable persistent thread.
It neither sends a model turn nor accepts app/provider content parity. Full
application/API cutover remains pending; do not mark the complete provider or
server migration accepted from these component checks.

Fork operations hold their source lock through outcome/cleanup and use bounded
admission and candidate counts. Dropping a receipt cancels work, while an owned
worker continues cleanup; `cancel_and_wait` and `drain_forks` expose completion.
Receipt adoption has no following await, so cancellation cannot consume the
child identity and lose it before returning. Adopted identities transfer
responsibility to the application; it must bind/journal them before publishing
the local session. Application admission must request deferred goal continuation
and reconcile inherited goals before the child can execute. Requests that may
have been delivered are never replayed.

Late cleanup uses the maintained ancestry/cwd/time-window evidence, excludes
known/claimed identities and preserves history when candidates are ambiguous.
Directory resolution runs on a blocking worker, outside stdout observation.
Generation-local identity epochs capture pre-request evidence without copying
the full index, and tombstones survive disconnection until workers retire.
Failed deletion retains typed cleanup references and fences thread/turn/goal/
history adoption until a guarded retry succeeds. Without an attached persistence
port these references remain generation-local/in-memory. With
`RuntimePersistence`, source binding is checked before SDK fork; each positively
identified fresh child gets its explicit legacy-compatible binding and abandoned
reference before a receipt can be offered. Cancellation joins publication and
cleanup. Binding collisions deny deletion authority, including retries. A
successful SDK delete followed by failed local acknowledgement does not repeat
the delete within the generation. Post-SDK metadata errors retain sent-delivery
evidence so callers cannot treat them as a safe creation replay.

`ForkLedger` requires retained dual process fences. Its private files reject
links, unsafe owners/modes, oversized data and publication conflicts. Prepared
transactions fsync intent, binding, ledger and then retirement in order;
recovery accepts only exact before/after states, preserves unknown ledger fields
and refuses conflicts. The independent daemon recovers metadata before listening.
The maintained Python source refuses an outstanding native provider transaction
with either storage flag, without requiring the wheel. Legacy signed installers
still need the upgrade/rollback bridge; this source guard does not retrofit them.

Receipt adoption alone **does not resolve** a durable orphan. The application
must prove a committed non-staged session before clearing its fence. The
`execution` crate now performs that durable session/scope verification under a
registry effect barrier and prefers committed ownership in startup recovery.
Its separate recovery SDK generation requires an explicitly supplied original
scope/configuration. Its lazy store resolver now verifies archived credentials
and canonical/legacy hashes after the ownership check, then owns a separate
configured SDK through retirement. The native store now owns recoverable
retention/save/reset; application session pinning/live reconfiguration, full
inherited-goal admission, shared-runtime legacy-alias handling, busy/subagent
authority and supported older SDK/path policies remain pending. Missing legacy orphan bindings cannot
be guessed as the normal account for deletion. Scope matching is currently
exact; verified legacy binding aliases and credential selection still belong to
the pending application cutover. Canonical-path errors fail closed.

`fork_ledger_driver` is a fixture-only process for SIGKILL checkpoints. The tests
verify each preparation/retirement boundary, legacy store readability, conflicts,
provider scope, and daemon recovery across its real authenticated HTTP boundary.
They do not substitute for client/app or native provider content parity.

`manual_native_codex_forks.py` exercises the actual native CLI using a loopback
deterministic Responses model stub. The CLI produces its own persisted history,
forks at a completed turn, retires an unadopted child on cancellation, retains an
adopted child across restart and deletes only that child. Its file disappears
while the parent's bytes remain unchanged. No existing credentials, desktop or
deployed service are used. The [Responses streaming reference](https://developers.openai.com/api/reference/resources/responses/streaming-events)
defines the fixture envelope; this synthetic backend does not accept live
model output, reasoning retention or Codex/Claude desktop parity.

`manual_native_codex_durable_forks.py` additionally attaches the Rust ledger to
an isolated real CLI generation. It completes a native turn with the loopback
model stub, joins cancellation/deletion, and verifies that an uncommitted receipt
retains its binding/fence across process restart while parent history bytes stay
unchanged. Native application-session adoption is deliberately unaccepted.

`credentials_driver` is a fixture-only secret-free reader/configuration surface.
Differentials compare private-store selection, epochs/verified restoration,
legacy retention, endpoint normalization and secret isolation with the maintained
Python store. `manual_native_codex_credentials.py` uses two local model stubs:
the actual CLI routes an old thread's turns to its original endpoint/key before
and after replacing settings, while the replacement receives no model requests.
Store-backed recovery from the current profile retires an old orphan; Forget
rejects a later cleanup and retains its ledger reference. See the credentials
README for the pending settings, manager and application gates.

Native settings writes have a private two-phase journal with a strict state
contract and exact byte rollback before commit. After the durable decision,
recovery completes the pointer publication and never deletes a selected key.
SIGKILL, lost ownership, namespace conflicts and read-only-directory checks cover
failure boundaries. Current standalone startup recovers these transactions before
listening; the maintained Python guard rejects unresolved settings without a wheel.
The native credential manual harness now performs save/replacement/Forget through
`credentials_driver` (pass `--credentials-driver` explicitly), with Python acting
only as the compatibility reader/oracle. Full settings UI, native probe evidence,
session pinning and live SDK handoff remain pending.

`activity` exposes only request/server-request scopes and generation closure,
never payloads, keys or model text. Delivered requests retain bounded ambiguous
ownership after waiter loss until a native response arrives. These entries count
against admission capacity; queued/guard-denied requests do not become ambiguous.
Activity watch receipts cover admission, response, inbound resolution and selected
native lifecycle notifications. Scope extraction borrows parameters and copies
only identity strings, without projecting the request's content again.
Runtime `LocalActivity` also tracks autonomous native turns, observed parent edges
and goal states, without inventing AgentsDock turns/events. Application admission
and idle handoff orchestration now live in `execution/codex/idle`. These ports do
not themselves assemble manager routing, automatic wakeup/drain or public APIs.
