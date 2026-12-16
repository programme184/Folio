# Native Codex output projection

This application port consumes already-owned native turn notifications. The
caller supplies the native receive sequence, bound thread/run identity, server
timestamp and committed journal anchor. None is an HTTP authority field.

`Projector` keeps provider-exposed summary and plaintext reasoning independent.
It never reads encrypted reasoning. Indexed sections retain their native order;
live items retain the timestamp and `after_seq` from their first delta. Snapshots
prefer summaries, expose at most 256 items/one million Unicode characters and
mark display truncation without truncating the retained completion fallback.
Native completed text is authoritative. Interrupted incomplete thinking retains
its original anchor and a partial marker. Late completed-item deltas and prior
turn terminals cannot revive a stream or replace a successor's output.

Completed agent messages retain commentary/final-answer semantics. Phase-less
messages wait for the next trace item or successful terminal before becoming
commentary/final text. Stop cannot promote buffered final text. Native internal
user-message items are not human turns. Tool names, arguments and structured
outputs retain the maintained command/file/MCP/dynamic/collaboration/search/image
shapes; collaboration presentation grants no subagent authority. Tool fallback
output retains a configurable tail (12,000 characters by default) and an explicit
truncation marker. Reconnect notices are not terminal errors; explicit no-retry
and actual failed-completion errors retain their meaning.

`Effects::commit` assigns event IDs/timestamps and commits durable effects in
order through the chat journal, one record at a time. The whole callback must
remain manager-owned across these awaits. After storage uncertainty the caller
must end/recover the run, not retry through the advanced projector. Live snapshot
clears must follow the durable writes. The port does not publish snapshots to a
desktop socket or provide the instance/revision/coalescing supervisor itself.
Publication now waits on shared journal byte/queue admission before transferring
ownership, preserving output under ordinary backpressure rather than retrying
an uncertain write or reporting a full queue as storage corruption.

Native output is bounded: 8 MiB per buffered text channel, a 64 MiB retained
content guard and bounded item/section ownership. Unsupported/malformed ownership
fails closed. Existing schema-specific helper compatibility is covered by
differentials against the maintained source; these are not arbitrary Python
object/string-conversion compatibility claims.

The production `runs` port composes a retained lease, durable first-thread
creation, typed native turn, this projector and the real journal. The isolated
manager fixture now calls that source port. Actual Codex
0.177.1 completes a synthetic model request and stores its native answer unchanged.
This is an SDK/application-port check. Public turn admission/idempotency/queue,
stop/steer recovery, live snapshot supervision, provider source proof, account/
usage, subagents, compaction/artifacts/code-diff hooks and real desktop/live-model
acceptance remain migration work. Claude has its own unaccepted native content
contract; no Claude parity follows from these Codex checks.
