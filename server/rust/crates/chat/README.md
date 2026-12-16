# Chat journals and client projection

`journal` retains the maintained reverse-sequence/crash-tail adapter. `catchup`,
`page` and `egress` provide bounded history reads with application-supplied
visibility and provider-source proof. They do not authorize a turn.

`writer` is a separate native append port. It retains the process state lease
and a pinned private journal descriptor, acquires an exclusive leaf lock, scans
the existing journal once, then appends without rereading or replacing history.
Each event must have an application-generated ID, timestamp and type. The writer
assigns session ID and an exact decimal sequence. Existing records must have the
same session and contiguous sequences; imported histories require a separately
validated import path. This strict writer does not reinterpret permissive legacy
history as native source proof.

Records/batches are bounded at 16 MiB and batches at 64 events. The larger record
limit retains completed multi-byte reasoning beyond the live display budget.
Recovery retains
a complete final record that lacks only its newline and truncates a syntactically
incomplete crash tail. Complete corrupt records, invalid envelopes, foreign
sessions and sequence conflicts preserve the bytes and fail closed. Replaced
paths, links, unsafe ownership/modes and concurrent in-place changes fence the
writer. Failed writes may have persisted a complete prefix; they must never be
automatically replayed. A fresh owner explicitly scans/reconciles the journal.

`delivery::Journal` adds an eight-batch admission queue and a 32-batch shared
broadcast ring. Default journals share process-wide admission of 64 MiB in
serialized event credits and 64 open writers. A publication retains its charge
through queue, disk, broadcast and receipt references, including references held
after the original journal closes. Explicit host/test budgets use the same
mechanism. Credits include serialized payload and envelope reservation; this is
not a claim to bound provider buffers, arbitrary caller copies or all host RAM.
Preflight counts encoded bytes without allocating a second payload buffer.

`append` rejects full admission before accepting a write; `append_wait` waits
for budget and queue capacity through notifications, without polling or replay.
Closing wakes unadmitted waiters and drains only sends that preceded its fence.
An unpolled queue reservation cannot hold the writer/shutdown open or materialize
a later event. Permanently oversized batches are rejected instead of waiting.
Hosts must fence journal admission before joining callbacks that may be waiting
for credits; retained publication references remain charged until released.
Admission owns the write after its receipt is dropped. Disk work
runs on blocking workers only while opening or appending; there is no idle
thread, scan, poll or global registry write. A successful fsync precedes the tip
and broadcast receipt. Lag is explicit. Closing fences all handle clones, drains
accepted batches, closes subscriptions and releases the leaf lock before its
completion receipt. Storage uncertainty closes the stream and fails queued
requests without broadcasting guessed output. The application must bound total
open journals and coordinate registry/application-event mutations with the same
chat lifecycle ownership.
Production lifetime assembly, provider-buffer budgets and publication-preserving
HTTP/WebSocket adapters remain required before exposing these channels publicly.

The native persistence contracts exercise real filesystem ownership, replacement,
tail repair, lost waiters, backpressure, lag and joined shutdown. The marked
`event_delivery_driver` additionally verifies real-process SIGKILL recovery and
actual partial writes using an isolated process file-size limit. It never fills
a host disk. Neither these checks nor these modules accept public provider
execution, timeline mapping, authenticated HTTP/WebSocket assembly, desktop
behavior or live Codex/Claude parity. Those integrations remain migration work.

`receipts` stores compatible private send receipts, validates native acceptance
publication evidence and performs bounded restart recovery. Its application
coordinator lives in [execution send acceptance](../execution/src/receipts/README.md).
Receipt IDs/results are idempotency facts, never provider or routed authority.

```sh
cargo test -p agentsdock-chat -p agentsdock-storage
cargo build -p agentsdock-chat --features fixture-tools --example event_delivery_driver
```
