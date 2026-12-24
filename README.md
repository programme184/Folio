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

### 1. Set up the server machine

Install these tools on the machine that will run agents and hold project files:

| Requirement | Purpose |
| --- | --- |
| Linux or Apple silicon macOS | Supported AgentsServer hosts. Native Windows server installation is not supported. |
| Node.js 22.14 or later with npm | Runs the AgentsServer installer and supported server tools. |
| [`uv`](https://docs.astral.sh/uv/getting-started/installation/) | Creates the server's managed Python runtime. |
| `tmux` | Provides persistent IDE terminals and supports managed server updates. |

On macOS with Homebrew:

```sh
brew install node uv tmux
```

On Linux, install Node.js and `uv` using their official instructions and install
`tmux` using your distribution's package manager. Verify the tools in the same
terminal:

```sh
node --version
npm --version
uv --version
tmux -V
```

### 2. Install AgentsServer

Run this as the server owner, without `sudo`:

```sh
npm install -g agentsdock
agentsdock list
```

On a new machine, setup creates and starts the default server, usually on port
`7850`. `agentsdock list` shows its status and connection addresses. To display
the default server's access token again:

```sh
agentsdock token default
```

The CLI install does not replace or update an existing server. Use Folio's
server update controls for an existing installation, or see the
[AgentsServer install and update guide](server/README.md). To add another
isolated server on the same machine, use `agentsdock new`.

Install and sign in to the provider tools you plan to use on the server machine.
For example:

```sh
claude auth login
codex login
opencode auth login
cursor-agent login
```

The Cursor executable may be named `agent` on some installations. Gemini uses
an API connection in Folio's **Settings → My Agents** and requires a compatible
AgentsServer and Gemini CLI. Provider setup details are in the
[server provider guide](server/README.md).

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
| On the same Wi-Fi or LAN | The server's listed LAN address and port. |
| Over another network | The server's Tailscale or other private-network address. |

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

The maintained server source is in [`server/`](server/). Install or update a
development server from this checkout with:

```sh
cd server
./install.sh
```

The server installer creates an isolated runtime and preserves server state
across updates. Read [`server/README.md`](server/README.md) before installing
or updating a server. The separate AgentsServer repository is the compatibility
export and legacy download destination; develop server changes here.

### Mobile client

Mobile work is maintained separately in [`mobile-react/`](mobile-react/) and
has its own dependencies, validation, and distribution channels. Read
[`mobile-react/README.md`](mobile-react/README.md) before setting up that
package. A desktop source build does not build or update mobile apps.

## Repository map

| Path | Contents |
| --- | --- |
| [`electron/`](electron/) | Folio desktop app, shared web views, and IDE integration. |
| [`server/`](server/) | AgentsServer source, installer, CLI package, and server tests. |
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

Original project code and documentation are licensed under the Apache License
2.0. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). Third-party components
retain their own license and attribution notices.
