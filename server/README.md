# Folio Rust server

The standalone server lives under [rust](rust/). Build it with a stable Rust toolchain supporting edition 2024. Keep this directory intact, including VERSION, LICENSE, NOTICE and the third-party notices.

## Build and test

Run these commands from the server directory.

```sh
cd rust
cargo build --locked -p agentsdock-server --features interactive-shares,team-member
cargo test --locked --workspace --features interactive-shares,team-member
```

## Start an isolated local desktop service

The following example uses a POSIX shell, a new state directory and an installed Codex CLI. Set AGENTSDOCK_AGENT_TOKEN to a private random ASCII token in your environment before starting. Use that token when connecting Folio to the loopback address. Pick a free port if Folio already owns port 7850.

```sh
export AGENTSDOCK_NATIVE_DESKTOP_PREVIEW=1
export AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND=1
./target/debug/agentsd serve --state-dir "$(mktemp -d)" --bind 127.0.0.1 --port 7850 \
  --codex-bin "$(command -v codex)" --codex-home "$HOME/.codex"
```

Windows desktop packaging stages agentsd.exe and enables the local workspace preview. Keep the existing Rust state directory when updating the desktop. Back up existing data separately. There is no automatic conversion of Python state.

## Compatibility

The Python server, managed installer, SSH installation and signed server update routes have been retired. Build replacements from source. The native desktop preview requires loopback. The general listener continues to report HTTP 503 until production readiness is established. Team host support is incomplete. See [Windows coverage](rust/WINDOWS_PARITY.md) for migration notes.

## License

AgentsServer is licensed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) for attribution. Third-party components retain their respective copyrights and licenses.
