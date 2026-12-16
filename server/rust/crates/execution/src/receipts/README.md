# Native send acceptance ownership

`Receipts` coalesces one server-derived request fingerprint per session/request
ID. Accepted callbacks belong to the service across waiter loss. A private role
claim prevents two receipt coordinators from operating on the same owned state;
bounded task admission and weak per-session lifecycle gates require no timer or
full-session scan. Missing/staged sessions fail before receipt directory creation.

The trusted callback validates current policy and commits `turn_started` or
`turn_queued` before dispatching provider/queue execution. It returns `Acceptance`
with the response and the actual native journal publication. Opaque publication
origin, file generation, byte boundary, session/request ID and accepted response
are checked before writing the accepted receipt. Returning an invented run ID
alone cannot claim success. The normal path verifies this evidence without
rescanning an arbitrarily hot journal suffix. Long provider execution belongs in
its separate manager-owned task; this callback owns admission, not the entire run.

`chat::receipts` retains the maintained `turn-receipts/<request-id>.json` format
and four-field journal stamp. Existing accepted receipts return accepted IDs,
not a stale cached session; the API reprojects the current session separately.
Pending restart recovery scans only the pinned suffix, capped at 32 MiB with a
16 MiB record bound. Queue-to-run transitions keep the original queued receipt.
Legacy receipt documents may be up to 16 MiB because they embedded public-session
catalogs; new native receipts retain only accepted IDs and no session snapshot.
Conflicting fingerprints, replaced/shrunken/foreign journals, incomplete framing
or unsupported/uncertain records preserve bytes and never authorize a resend.
Startup must recover native journal framing before attempting receipt recovery.

The callback still requires the app's current permission, deletion, backend,
file/routed-reference and queue rules. Fingerprints must cover the complete
validated request and are never accepted from client-provided authority fields.
Other app mutations/deletion must use `lifecycle()` from this same coordinator;
independent stop/control must remain routable while launch admission waits.
Fence journal admission before joining callbacks that may await event credits.
Shutdown itself is host-owned after its waiter disappears and releases the role
claim after all accepted callbacks join. Other feature callbacks require their
own host shutdown join.

Targeted filesystem/ownership contracts and the marked `turn_receipt_driver`
exercise coalescing, caller loss, legacy records, acceptance evidence, joined
shutdown and actual SIGKILL between durable admission and receipt completion.
The `turn_receipt_driver` action records admission only. A separate manager
fixture now composes the production `codex::runs::start_accepted` callback:
durable started evidence, receipt completion independently of a running native
turn, terminal publication and cached-ID reuse after restart. Real process
SIGKILL after native dispatch but before receipt completion recovers acceptance
without sending input again. Actual isolated Codex CLI/model-peer checks also
exercise this source composition. They do not expose a public turn route or
accept desktop/live-model behavior. Public request parsing, queue/run recovery,
source proof and real desktop/provider acceptance remain migration work; health
stays gated. See [Codex run contracts](../codex/runs/README.md).
