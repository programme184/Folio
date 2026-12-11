# Rust server migration workspace

This workspace starts the Python-to-Rust migration with the bounded JSONL
journal scanner. The existing `server/transcript_reader.py` facade still owns
record counts, cursor/receipt objects and default production behavior. The
native extension parses and projects each record and hashes raw receipts when
explicitly enabled.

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
