# SQLite mailbox read-receipt comparison

Build and run from the repository root:

```sh
cargo build --manifest-path server/rust/Cargo.toml --locked -p agentsdock-mailbox --examples --release --target-dir /tmp/agentsdock-rust-target
server/.venv/bin/python benchmarks/mailbox_sqlite/bench.py --native /tmp/agentsdock-rust-target/release/examples/benchmark --messages 10000 --runs 5 --output /tmp/mailbox-comparison.json
```

Every sample clones the same synthetic database. Both implementations use one
connection, `BEGIN IMMEDIATE`, WAL, synchronous FULL, limit 25, the same route
scope, complete bounded message/user-delegation projection, fixed unread
snapshots and durable read receipts. Each page has a new request ID, matching
explicit independent read requests; this is not an unbounded query shortcut.
The complete receipts are compared by SHA-256 after normalizing random read
IDs, preserving their relationships. A mismatch rejects the comparison.
Execution order alternates and every trial gets fresh unread state. The
native worker owns SQLite directly; the test RPC driver is not timed.

The timed interval includes transactions, queries, projection, UUID allocation,
byte bounds and commits, retaining receipts for output comparison. It excludes
process startup, opening/configuring SQLite and final result serialization.
Linux `/usr/bin/time` records CPU and peak RSS over the whole worker lifetime;
RSS includes accumulation of all returned pages. These are component results,
not server throughput, single-request tail latency or app acceptance.

Local development observations, 2026-12-11; raw samples are in
[results.json](results.json):

| Workload | Python median | Rust median | Python median peak RSS | Rust median peak RSS |
| --- | ---: | ---: | ---: | ---: |
| 2,000 messages, 3 runs | 0.2158 s | 0.2233 s | 33,000 KiB | 21,304 KiB |
| 10,000 messages, 5 runs | 1.2796 s | 1.2582 s | 79,488 KiB | 83,548 KiB |

The smaller run produced identical 81-page receipts; the larger produced
identical 401-page receipts. Python 3.12.14 used SQLite 3.53.1; bundled native
SQLite was 3.55.0. SQLite versions, filesystem commits and result retention
confound language-only conclusions. These small samples do not establish a
reliable latency or memory advantage. Full app and provider workloads,
startup, cancellation and latency percentiles remain migration acceptance gates.
