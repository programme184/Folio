# Owned single-turn consumption

`runs::start` is a trusted application port. `Prepared` contains resolved native
permission/configuration and input, not parsed or authorized HTTP fields. The
process-owned journal root must equal the manager root. The manager prepares a
persistent thread and holds its borrower lease through stream, control and disk
cleanup. Dropping the returned work waiter does not cancel the callback. Dropping
the stop handle does not mean Stop.

`start_accepted` connects the pump to `Receipts::submit`. Its submit callback
already holds that coordinator's lifecycle gate; never recursively acquire it.
The caller validates current policy, run/goal ownership, permissions, references
and files. `Admission` carries trusted display payload
and shared run provenance; it rejects event-envelope overrides. It grants no
authority by itself. Native thread creation/resume settles first; the callback
then commits `turn_started` with that exact native thread before dispatching any
native turn input. The native user-message client ID is forced to the application
run ID for later reconciliation; prompt-text equality is never identity proof.
Its separate acceptance signal carries the actual durable publication to the receipt store,
and returns without waiting for the model. Lost acceptance waiters cannot cancel
execution. Repeated accepted IDs never create another native turn.

Native notifications are consumed concurrently with `turn/start` acceptance.
An actual terminal can settle the stream before a delayed or missing RPC ACK;
input is never replayed. Projection receives real UTC timestamps and the current
committed journal cursor. On the accepted path, actual native completion commits
an error event when supplied, then `turn_finished` with the native result,
exit/stopped facts, exact provider identity and shared provenance. The lower-level
`start` port remains available for already-owned adapters without application
acceptance/lifecycle records. Neither entry point is a public HTTP request parser.

Stop is monotonic and independent of application lifecycle gates. Once the native
turn identity is known, exactly one guarded interrupt is issued while the stream
continues to drain. Partial thinking is committed before terminal completion.
An interrupt ACK alone is not completion. Uncertain delivery/stream/storage or
missing terminal returns a recovery error; unresolved native ownership fences
another turn. No shared SDK generation is closed by a chat's Stop.

The manager shutdown watch requests Stop and allows five seconds for cooperative
drain; an explicit Stop allows thirty seconds. The watchdog covers the whole pump,
including journal admission backpressure. It then drops the unfinished pump and
joins the journal before releasing the lease. Shutdown subsequently closes the
manager's generations. No missing terminal becomes synthetic success. These
timeouts bound joining, not proof that an upstream action never occurred.

This port does not supply public turn policy, live snapshot transport,
queue/steer/goals, approval callbacks or host-crash run reconciliation. Uncertain
streams never fabricate a terminal. Pending receipt recovery after SIGKILL uses
the started event and skips dispatch, even if the prior turn remains unfinished.
That accepted receipt is not evidence of native completion; active-run recovery
and source-proof projections still need application assembly. These ports cannot
replace those policies in HTTP or enable readiness.

Before starting or resuming an SDK, the run port inspects the journal while
holding the same exclusive writer that would publish the new run. A receipt-
backed Codex start without a matching native run/thread terminal fences new
input. Repeating its original request ID can still return its accepted receipt.
Inspection reuses the writer's verified opening scan and holds only a bounded
lifecycle summary. The fence does not itself reconcile the unfinished turn with
Codex or publish a recovered terminal.

`inspect_recovery` obtains a manager lease on the registered native thread and
looks for the exact application user-message identity in up to 16 recent
Codex turns. Missing, ambiguous or unrecognized history supplies no recovery
evidence. An exact match identifies the native turn and observed status. It
does not replay input, publish provider output, or clear the fence. The real
CLI harness verifies this with an isolated journal missing its terminal row.

`reconcile_completed` uses the same proof for the newest completed turn with
one user-text item and one final answer. Between them it accepts either
reasoning items with exposed historical text or a single completed command
with persisted command, working directory, output, and exit code. It reuses the live output mapper and only appends the
missing ordered suffix and standard terminal. Existing matching records keep
their original timestamps and live anchors. Newly recovered records use
recovery-time timestamps and do not invent live anchors. Repeating recovery
after a partial write is safe because the pinned journal supplies the prefix
on every attempt. Conflicting output, other tool shapes, incomplete reasoning,
nonterminal or interrupted status, and special run metadata stay fenced.
The strict native operational realm exposes this as
`POST /internal/native/v1/codex/sessions/{id}/recover-completed`.
`POST /internal/native/v1/codex/sessions/{id}/recover-terminal` also restores
the stopped terminal for the exact latest interrupted Codex turn. It can
restore completed reasoning items from native history and retain a proven
partial reasoning suffix already in the journal. A missing completed item
cannot be inserted before an existing partial record. Recovery preserves
existing bytes and timeline anchors and does not interrupt Codex again.
Conflicting identity or anchors, tool output and incomplete native evidence
stay fenced. Both routes return `recovered` or `idle`, or
HTTP 409 when the run remains unresolved. Public admission and startup do
not invoke them yet.

The marked manager fixture now calls this production source instead of carrying
its own turn pump. Real stdio process tests cover terminal-before-ACK, partial
thinking Stop, caller loss, cooperative and unresponsive shutdown, definite
rejection and uncertain output fencing. An actual isolated Codex CLI with a
synthetic Responses model also completes through durable acceptance and terminal
publication, then reuses the receipt after restart without model dispatch;
this is not live-model, native-client content parity or desktop acceptance.
