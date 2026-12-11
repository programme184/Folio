# AgentsServer modular and native-code migration

## Decision from the first experiment

The event-journal projection experiment in `benchmarks/history_scan` points to
Rust as the best candidate for bounded, CPU-heavy parsing on this machine.
It does not establish a whole-server speedup. The existing Python FastAPI
service, provider adapters, database state and desktop protocol remain the
production path. The first production extraction moves bounded diagnostic
JSONL tails into `server/jsonl_tail.py` without changing their behavior.

## Module boundaries

| Owner | Responsibility | State rule |
| --- | --- | --- |
| Gateway | HTTP/WebSocket authentication, protocol versions, authorization | No durable chat state |
| Chat ledger | sessions, event journal, read cursors, history import | Single writer per chat; durable receipts |
| Execution | queue, turns, cancellation, provider lifecycle | Preserve native provider events and ordering |
| Provider adapters | Codex app-server, Claude Agent SDK, others | Provider-specific behavior stays behind this boundary |
| Workspace | files, terminal, Git, intelligence, port tunnels | Chat and server identity checked on every request |
| Scheduling | jobs, cron, recovery | Idempotent admission and restart recovery |
| Team and sharing | routes, mail, public shares, grants | Explicit authority and revocation |
| Update and installation | signed package metadata, compatibility bridge | Old installed clients remain supported |

These are ownership boundaries, not instructions to create separate network
services. Start as modules in one process; add an IPC boundary only when it
has a measured benefit and a complete lifecycle contract.

## Migration gates

1. Record baseline p50/p95/p99 time, CPU, RSS, startup and throughput for
   journal import, large-history open, concurrent WebSockets, and restart
   recovery. Separate Python CPU time from disk, SQLite and provider waits.
2. Extract one owner at a time from `agent_server.py`. Preserve existing route
   payloads, authentication, error bodies, event ordering and state files.
3. Implement a contract-complete Rust journal scanner in an isolated package.
   Its current benchmark prototype lacks raw receipts, cancellation, resource
   limits, concurrent append fencing and malformed-input parity. Test all of
   these before it can touch production history or recovery.
4. Run identical server tests and native desktop journeys against both
   implementations, including separate Codex and Claude parity checks.
5. Compare the end-to-end baseline and rollback behavior. Adopt the native
   implementation only if its measured benefit exceeds its build, packaging
   and operational cost. Preserve the Python path until installed old-version
   upgrades and recovery are validated.

Go remains a candidate for concurrency-oriented modules. The journal parsing
microbenchmark alone does not reject it as a server language. Desktop
TypeScript and mobile targets have separate scopes; this plan makes no mobile
changes or release authorization.
