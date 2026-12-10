# Folio IDE window: research and implementation plan

Status: implementation in progress, 2026-12-09. A local Code OSS build, a
session-bound Agent panel, UTF-8 remote filesystem, and server terminal have
passed an isolated offscreen app/server trial. The full remote extension host,
language tools, debugger, change review, and provider-native Agent presentation
remain pending. The selected presentation is **a separate IDE window**; Folio's
existing paper/chat window remains available at the same time.

## Findings

- The downloaded source is Microsoft Code OSS 1.151.0 at
  `2db3061a722685fa020b841c4c7089d389f93400`. It was compiled into a
  local Linux Code OSS directory. Its own `.nvmrc` requests Node 24.22.3 and
  `package.json` requests pnpm 12.16.0. Follow the
  [upstream build guide](https://github.com/microsoft/vscode/wiki/How-to-Contribute)
  for repeat builds; the temporary checkout is not a runtime dependency.
- Code OSS already owns editor tabs, explorer, source control, debugging,
  terminals and extensions. Folio already owns authenticated server profiles,
  chats, provider streaming, paper context, workspace text files and limited
  language intelligence. The product integration should reuse each owner.
- A VS Code extension can contribute a chat view, commands, editor selection,
  CodeLens/inline decorations, and a filesystem provider. Its [webview API](https://code.visualstudio.com/api/extension-guides/webview)
  requires resource restrictions and a content security policy.
- A virtual filesystem is useful for an early file-editing prototype, but
  [virtual workspaces restrict extensions that need local executables or file
  paths](https://code.visualstudio.com/api/extension-guides/virtual-workspaces).
  Cursor-like terminal, debugger, language server and extension behavior needs
  an actual remote extension host beside project files.
- Microsoft's [Remote Development extensions are not open source and have
  redistribution restrictions](https://code.visualstudio.com/docs/remote/faq?from=20423&from_column=20423).
  Code OSS also does not inherit the [Microsoft Visual Studio Marketplace
  service](https://github.com/microsoft/vscode-wiki/blob/main/Differences-between-the-repository-and-Visual-Studio-Code.md).
  Use the OSS server source and a permitted extension source/catalog; preserve
  MIT and third-party notices.
- Cursor's current IDE release notes say the old editor/terminal Cmd+K inline
  prompt was retired in favor of sending the selection to Agent. Its current
  surfaces include Agent chat, Tab suggestions and review of agent changes.
  See [Cursor IDE release notes](https://prod.cursor.com/docs/release-notes/ide)
  and [Cursor 3 editor/Agents Window notes](https://prod.cursor.com/changelog/3-0).
  Match user-visible workflows, not Cursor's proprietary model or service.

## Product behavior

From a Folio chat with a valid project root, **Open in IDE** opens or focuses
one Code OSS window bound to `(server identity, workspace root)`. Its Agent
panel shows that chat's live timeline and composer, with the same provider,
model, permissions and server-side session identity. The Folio paper window can
send a selected passage or file location to the IDE. An editor selection can
be explicitly attached to the selected Folio chat. Both windows observe the
same server events; each has its own view state and unsent draft.

An agent's file edits appear as changes in the IDE editor and source control.
The user can inspect each diff and keep or undo it with revision checks; an
agent must not overwrite an unsaved editor buffer. A server or project switch
opens/focuses the correctly bound IDE instance and never carries credentials,
late messages or a draft into another instance. Closing either window leaves
the other usable.

## Architecture decision

```text
Folio desktop window ────────┐
                            │ versioned, authenticated local bridge
Code OSS IDE window ─ Folio extension ──────── AgentsServer
       │                            │                │
       └── OSS remote connection ───┘         project files / agent sessions
                                                / terminal / extension host
```

Use a **separately packaged Code OSS process**, not a second workbench in
Folio's Electron renderer. Folio main launches/focuses it with an isolated
user-data directory and a bundled Folio extension. A local IPC endpoint
(Unix socket or named pipe) connects the extension to Folio; an instance-bound,
short-lived challenge authenticates the connection. No persistent server token
is placed in command-line arguments, URLs, extension settings or webviews.
Protocol messages use the versioned contract in
[`electron/src/shared/ide-bridge.ts`](../electron/src/shared/ide-bridge.ts),
expanded with acknowledgments, cancellation, event sequence, reconnect and
capability negotiation. Folio main is the authority for selecting the server
profile and issuing scoped connections. The server rechecks every filesystem
and terminal request against the selected project and profile.

For remote projects, build an OSS remote agent from the pinned VS Code source
and manage it on the AgentsServer host. Make its installation and lifecycle
explicit. Verify the remote protocol against the exact pinned Code OSS client.
The separate remote agent must use scoped authorization and must not inherit an
agent chat's provider capability. The first technical spike should prove a
remote file can be edited, searched and debugged in the Code OSS window while
the terminal runs on the same host. This determines whether the OSS remote
path is viable before investing in visual polish.

## Cursor-style feature sequence

### 0. Build and remote feasibility spike

Pin the source as a separately versioned dependency/fork; build and launch a
branded Code OSS development window; open one local test project. Then connect
to a disposable AgentsServer project and verify editor, file watch, search,
terminal, extension host and debugger location. Document any unsupported
remote capability before designing the chat panel around it.

### 1. IDE window and Folio Agent panel

Add the Folio **Open in IDE** entry point and window manager. Bundle a Folio
extension with an Agent side panel and commands for New chat, Focus chat,
Send selection, Open file/line, Stop request, and Review changes. Subscribe to
the existing server event stream with the same chronological/provider-specific
rendering rules as Folio. Keep drafts local to each window and make the active
chat selection explicit. Reuse the existing server's authorization and session
API; avoid a copied transcript or a new provider request on open.

### 2. Code context and change review

Attach the current selection, file, symbol and diagnostics to a prompt with
clear context chips. Add `@file`, `@folder` and symbol lookup through the
server's workspace index. Show agent edits in a review view with per-hunk
keep/undo, revision checks and conflict feedback. Define ownership when the
editor has unsaved changes or when another window edits the file.

### 3. Cursor Tab-like suggestions

Introduce a separate low-latency completion service with explicit model,
privacy and cost controls. Capture a bounded editor context, debounce requests,
cancel stale generations and render ghost text or multi-line diffs in Code OSS.
Measure acceptance, latency and resource use. Folio's existing chat provider
transport is not a completion API and should not be called on every keystroke.

### 4. Advanced agent workflows

Expose plan/review checkpoints, isolated worktrees, background runs and
follow-ups using the server's existing job/goal contracts where they fit.
Add project rules, MCP and codebase indexing only after their ownership and
permission model is explicit. A browser/design mode is a later, separate
surface with its own security and test plan.

## Gates for each stage

1. Targeted tests and type checks in Folio, the extension and the pinned OSS
   build; then build both desktop windows and the matching server package.
2. Exercise the actual UI through Folio → launched IDE → AgentsServer with an
   isolated profile and disposable project. Repeat after closing/reopening and
   switching server/profile; inspect real transport headers and server state.
3. Verify file conflict, unsaved buffer, cancellation, offline/reconnect and
   long-running agent behavior. Check both themes and narrow IDE width.
4. Preserve source notices and record the tested source commit, Code OSS build,
   server version and exact untested boundaries in `docs/DEV_LOG.md`.

No release, deployment or installation follows from this plan alone.
