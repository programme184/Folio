# Folio

<p align="center">
  <img src="docs/assets/folio-icon.png" alt="Folio" width="88" />
</p>

<p align="center">
  <strong>Read papers and work with coding agents in one desktop workspace.</strong><br />
  Keep a PDF beside your chat, open project files in the IDE, and connect to an agent server you control.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue.svg" alt="Apache 2.0 license" /></a>
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/contributions-welcome-brightgreen.svg" alt="Contributions welcome" /></a>
  <a href="server/README.md"><img src="https://img.shields.io/badge/backend-self--hosted-2563EB" alt="Self-hosted backend" /></a>
</p>

## About

Folio is a desktop workspace for research and software development. Its PDF
reader keeps papers and notes close to chat, while the IDE provides a remote
project workspace with file editing, code navigation, recorded changes, and a
persistent terminal.

Folio is the desktop client. **AgentsServer** runs on the machine that owns the
project files and agent command-line tools. You can connect to a server on the
same computer or reach one over a private network such as Tailscale. Providers
process requests according to their own service and account terms.

## Features

- **Read papers:** browse PDF folders, use the document outline, adjust the
  reader appearance, and keep Markdown notes beside a paper.
- **Ask in context:** select text to explain or send it to the active chat.
  Translation can be requested from the reader without changing pages.
- **Use a remote IDE:** browse and edit files on the server, open definitions,
  review recorded changes, and use the chat's persistent terminal.
- **Work with agents:** use Claude Code, Codex, Cursor, OpenCode, or Gemini when
  supported and configured by the connected server and client version.
- **Keep work moving:** use persistent chats, scheduled jobs, chat forks, and
  agent-to-agent handoffs where the selected provider supports them.
- **Review results:** inspect files, images, videos, and other artifacts
  produced during a run.

Provider and feature availability depends on the client version, server
version, provider installation, and account configuration. See the
[AgentsServer guide](server/README.md) for server-specific requirements.

## Install and connect

Folio desktop builds are not currently published from this repository. To run
the desktop app, build it from source using the instructions below. AgentsServer
can be installed separately on Linux or Apple silicon macOS.

### 1. Build the server

Use Rust and Cargo with edition 2024 support. From the checkout, run the following commands.

```sh
cd server/rust
cargo build --locked -p agentsdock-server --features interactive-shares,team-member
```

### 2. Start AgentsServer

Follow the [Rust server guide](server/README.md) to start an authenticated local service. The legacy Python installer and signed server updates are retired.

### 3. Build Folio desktop

Use Node.js 24 and the pnpm version pinned by the repository, currently
`11.9.0`:

```sh
git clone https://github.com/programme184/Folio.git
cd Folio/electron
pnpm install --frozen-lockfile
pnpm typecheck
pnpm test
pnpm dev
```

`pnpm dev` starts the desktop development app. `pnpm build` compiles the app
without packaging an installer. Platform packaging instructions are in
[`electron/README.md`](electron/README.md).

### 4. Connect Folio

Add the server URL and token in Folio. Choose an address that the device running
Folio can reach:

| Where Folio runs | Address to use |
| --- | --- |
| On the server machine | The local address, usually `http://127.0.0.1:7850`. |

The native desktop preview requires a loopback connection.

`127.0.0.1` points to the device where Folio is running. It cannot reach a
server on another computer. Keep the token private and do not expose the agent
port directly to the public internet.

## Development

### Desktop

```sh
cd electron
pnpm install --frozen-lockfile
pnpm typecheck
pnpm test
pnpm build
```

Read [`electron/README.md`](electron/README.md) for platform packaging,
Code OSS integration, and desktop-specific development notes.

### AgentsServer

Run `cargo test --locked --workspace` from [server/rust](server/rust/).

### Mobile client

Mobile work is maintained separately in [`mobile-react/`](mobile-react/) and
has its own dependencies, validation, and distribution channels. Read
[`mobile-react/README.md`](mobile-react/README.md) before setting up that
package. A desktop source build does not build or update mobile apps.

## Repository map

| Path | Contents |
| --- | --- |
| [`electron/`](electron/) | Folio desktop app, shared web views, and IDE integration. |
| [`server/`](server/) | Rust server source, integration tests and licensing notices. |
| [`mobile-react/`](mobile-react/) | React Native mobile client. |
| [`website/`](website/) | Product website and setup documentation. |
| [`docs/`](docs/) | Architecture, development operations, and release guidance. |
| [`team-hub/`](team-hub/) | Team Hub service and tests. |
| `Sources/`, `Apps/`, `ZenithDock.xcodeproj` | Legacy Swift clients. |

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md). Keep changes focused, use synthetic
test data, and preserve third-party licenses and attribution. Do not commit
credentials, private paths, chat transcripts, or screenshots containing user
data.

Read [`docs/APP_DEV_OPERATIONS.md`](docs/APP_DEV_OPERATIONS.md) for hands-on
validation requirements. Source builds and tests do not publish a desktop
release, deploy a server, or upload a mobile app. Release and deployment work
uses the separate procedures in [`docs/`](docs/).

## License

Original project code and documentation are licensed under the
[Apache License 2.0](LICENSE). See [`NOTICE`](NOTICE). Third-party components
retain their own license and attribution notices.
