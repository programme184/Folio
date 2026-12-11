# Rust server migration workspace

This workspace starts the Python-to-Rust migration with the bounded JSONL
journal scanner. The existing `server/transcript_reader.py` facade still owns
record counts, cursor/receipt objects and default production behavior. The
native extension parses and projects each record and hashes raw receipts when
explicitly enabled.

The `unread_projection` crate now owns live unread provenance and the forward
and reverse recovery state machine. The Python adapter retains file opening,
snapshot identity checks, sparse-index resume and visibility callbacks. The
extension still uses the Python API for existing dicts and arbitrary-size
integer cursors; this is not yet a standalone Rust service.

`storage` owns raw journal append, rollback of imported batches, atomic session
snapshot publication and filesystem durability. Enable its bridge separately
with `AGENTSDOCK_RUST_STORAGE=1` in an isolated server with the native wheel
installed. Python still owns serialization, event sequence allocation,
mutation locks, the coalesced-save worker and broadcasting. Snapshots use
exclusive temporary files, publish by rename and have mode 0600 on Unix.
The independent storage switch permits rollback without changing the scanner.

## Installable native package

The package can be built with [Maturin](https://www.maturin.rs/config.html).
From `server/rust`, run:

```sh
uv tool run --from 'maturin>=1.9,<2' maturin build --release --locked --out /tmp/agentsdock-native-wheels
```

Install the resulting wheel into an isolated server environment using
`uv pip install --python <isolated-python> <wheel-path>`, then set
`AGENTSDOCK_RUST_JOURNAL_SCAN=1` for that process. The same opt-in controls
journal parsing, receipt hashing and unread projection. Do not install into a
running user's server as a test. The Linux wheel built on this development
host requires glibc 2.34; it does not establish support for older Linux hosts.
The CI workflow builds and tests on Ubuntu and macOS, but a workflow definition
is not evidence that both jobs have passed. Root LICENSE/NOTICE are copied
into the native package and checked for equality in CI.

## Local verification

Build outside the source tree to avoid mixing native artifacts with signed
server package inputs:

```sh
cargo test --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target
cargo clippy --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target --all-targets -- -D warnings
cargo build --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target --release
mkdir -p /tmp/agentsdock-native-py
cp /tmp/agentsdock-rust-target/release/lib_agentsdock_journal_scan.so /tmp/agentsdock-native-py/_agentsdock_journal_scan.so
PYTHONPATH=/tmp/agentsdock-native-py:server AGENTSDOCK_RUST_JOURNAL_SCAN=1 server/.venv/bin/python -m unittest server.tests.test_transcript_reader server.tests.test_rust_transcript_reader server.tests.test_large_transcript_import server.tests.test_local_sessions_import
```

The copy command above is for Linux. On macOS, use the `.dylib` build output
and Python's `.so` extension suffix. The extension uses Python's stable ABI
from 3.10; signed macOS/Linux wheels and installer inclusion still require
separate build and upgrade validation.

`AGENTSDOCK_RUST_JOURNAL_SCAN=1` deliberately raises an import error if the
extension is missing. There is no silent fallback after an explicit opt-in.
Without that variable, the server continues to use the Python scanner. This
native slice has not been included in a signed server package. An isolated
offscreen Linux app imported and resumed a disposable Codex transcript through
the real authenticated server transport; a live provider request and supported
old-install upgrade remain untested.

The native parser uses a 1,024-level stack safety ceiling even if an internal
caller requests a larger depth override. The normal reader limit is 96.
Removing this ceiling requires an iterative parser and differential tests.

The crate is new AgentsDock code under the repository's Apache-2.0 license.
Keep third-party notices and lockfile checks in the eventual release package.
