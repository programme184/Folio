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
- `runtime`: one-generation thread/load/name ownership, provisional/retained
  turns, guarded control and continuation, unsubscribe fences and native goals.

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

This is **not the complete Codex provider adapter**. The supported host still
uses `codex_app_server.py`. Runtime connection/credential selection,
account-usage/application callbacks, persisted session/thread bindings, fork
orphan cleanup, descendant/profile enumeration, review/background terminals,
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
It neither sends a model turn nor accepts app/provider content parity. Fork
cleanup and full application/API cutover remain next; do not mark the complete
provider or server migration accepted from these component checks.
