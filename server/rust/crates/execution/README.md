# Native execution application services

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
The store now provides recoverable settings mutation. Coordinating old live
session pinning, probe evidence and SDK reconfiguration, shared-manager alias
admission and full provider/API assembly remain migration gates.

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
That verifies write/read/SDK boundaries under isolation; it does not accept live
settings changes while turns/goals run or the application's settings UI.
