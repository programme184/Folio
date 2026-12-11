# Native session registry comparison

Build and run from the repository root:

```sh
cargo build --manifest-path server/rust/Cargo.toml --locked --release -p agentsdock-sessions --examples --target-dir /tmp/agentsdock-rust-target
server/.venv/bin/python benchmarks/session_registry/bench.py --native /tmp/agentsdock-rust-target/release/examples/registry_benchmark --output /tmp/session-registry-comparison.json
```

Each backend begins with the same 500-record synthetic snapshot. Every timed
trial performs 50 awaited mark-read operations, each with complete snapshot
encoding and atomic publication. Both paths use non-fsync flush semantics;
durable barriers are separately verified by storage tests. The script rejects
unequal complete snapshots or unequal write counts. Language order alternates,
all trials use fresh state and the Rust executable is a release build. The Rust
registry also validates its execution-owner fence on admission/publication.

Timing excludes imports, startup/loading, RPC/process transport, output decoding,
HTTP and provider turns. Python uses its maintained in-process SessionStore;
Rust times the actor and actual filesystem operations inside its executable.
The fixed clock is supplied equally. Python's maintained encoder retains
ASCII-escaped JSON (1,762,201 bytes here); native Serde writes UTF-8 (912,201
bytes). Equal parsed snapshots do not mean equal write volume; this encoding
policy difference confounds language-only conclusions. The native driver requires an explicit
fixture marker and never runs against existing application state.

Five Linux development samples gave medians of 0.134242 s Python and 0.120186 s
Rust; raw samples are in `results.json`. Filesystem/cache/scheduler variability
is visible, so this small component sample does not establish a robust language
advantage or whole-server latency/throughput improvement. CPU and RSS were not
measured. This benchmark does not replace failure, cancellation or app acceptance.
