# Folio IDE integration contract

## Current implementation (2026-12-09)

The top-right button opens the selected chat in a separate Code OSS window.
The bundled `folio-agent` extension connects to Folio through an authenticated,
session-scoped local socket. Folio forwards Agent timeline events and commands,
AgentsServer workspace text-file operations, and the server terminal. A server
profile switch closes the bridge. The IDE's left sidebar lists unarchived chats
from the opened project; its right secondary sidebar displays and sends the
selected chat's messages. The center remains the Code OSS editor. One Dark Pro
is bundled as a separately licensed theme. An isolated app/server trial exercised
two Agent turns, remote edit/save/conflict, and a terminal command; a later
layout trial exercised chat switching, draft retention, and a real Codex reply.
The IDE chat now follows Folio's message layout and reuses its timeline
projection and math delimiter normalization. It uses the same Markdown/GFM,
math and syntax-highlighting plugins: right-aligned user bubbles, unboxed
Agent answers, expandable activity, attached media and a bottom composer that
adapts to the secondary sidebar width. Its webview script and KaTeX fonts are
bundled during the Electron build without a runtime CDN. An isolated
packaged-app trial exercised a real Codex Markdown/math reply, an uploaded
image preview through the authenticated bridge and per-chat draft restoration.
The IDE now provides prompt editing, message pin/unpin, `@Chat` route selection
and a reply-through-Agent action on cross-chat timeline entries. The bridge
validates prompt ownership and route references against the active chat and
server profile. An isolated packaged-app trial submitted an edited prompt,
completed a two-chat Agent exchange using a route, exercised the reply action,
and pinned and unpinned a message through the server.
The project chat list offers a new-chat button and a right-click menu for
rename, pin, read state, fork, archive/unarchive, and confirmed delete through
the same bridge.

This is an initial integration, not completion of the contract below. The
filesystem currently supports UTF-8 text rather than binary data, and does
not provide complete watch, cross-directory move, search, remote extension
host, language-server or debugger behavior. The IDE directly imports Folio's Timeline, Composer, MediaGrid (through the
shared timeline), MarkdownContent and CodeReview components and styles. Its
host layer adapts the authenticated socket, workspace editor opening and native
image clipboard operations; it no longer maintains separate chat row/composer
renderers. Image paste uses the existing clipboard staging and upload grant
service. Workspace references and changed-file actions open the Code OSS editor.
Some main-app actions such as Team/skill selections and job management still
require Folio. Provider-native content and full lifecycle acceptance remain
pending real-app verification.
The current bridge is a
project-scoped JSON-lines protocol with one active chat per connection, while
the versioned request/event schema below remains a planned extension.

## Target

Folio keeps its paper and chat workspace. An IDE mode presents a Code OSS
workbench for the **same selected project** and returns to Folio without
changing the selected server, chat, or draft. The proposed upstream base is
Microsoft VS Code (Code OSS) 1.151.0, commit
`2db3061a722685fa020b841c4c7089d389f93400` (MIT). The copy in `/tmp` is a
development input, not a distributable dependency or a stable runtime path.

## Ownership and boundaries

| Owner | Responsibility |
| --- | --- |
| Folio | Server identity, authenticated connection, selected chat, draft and paper state, mode switch. |
| Code OSS workbench | IDE layout, editors, commands, extensions, debugger and workbench state. |
| AgentsServer | Project filesystem, terminal, language tools and agent sessions on the actual workspace host. |

An IDE instance is keyed by `(server identity, workspace root)`, not a local
filesystem path or a chat title. Switching chats within one project may reuse
the workbench; switching server identity must not reuse its file provider or
credentials. Folio is the only owner of its server token. A workbench receives
short-lived, scoped capabilities through the desktop main process, never the
operator token or an unrestricted URL.

### Desktop-to-workbench contract

The bridge uses request IDs, a protocol version, and an instance ID bound to
the current server profile generation. Each request and response carries the
instance ID. Closing or changing profiles invalidates pending requests.

```ts
type IdeRequest =
  | { version: 1; instanceId: string; requestId: string; kind: 'workspace.open'; root: string }
  | { version: 1; instanceId: string; requestId: string; kind: 'file.open'; path: string; line?: number; column?: number }
  | { version: 1; instanceId: string; requestId: string; kind: 'chat.focus'; sessionId: string }

type IdeEvent =
  | { version: 1; instanceId: string; kind: 'ready'; root: string }
  | { version: 1; instanceId: string; kind: 'file.active'; path: string; line?: number; column?: number }
  | { version: 1; instanceId: string; kind: 'error'; requestId?: string; code: string; message: string }
```

`workspace.open` requires a root selected from AgentsServer's configured
workspace roots. Paths in `file.open` are normalized relative to that root and
checked again on the server. Neither message grants file access on its own.
Requests to open an agent-generated file from Folio use this bridge; the IDE's
active file can be attached to a Folio draft only through an explicit user
action.

### Filesystem and terminal contract

The Code OSS filesystem provider must use the existing AgentsServer
workspace-files API for reads and revision-checked writes. It must also support
the workbench's directory enumeration, watch, binary content, and rename/move
semantics before enabling corresponding IDE commands. The current Folio API is
chat-scoped and UTF-8-text-oriented; it is not sufficient for a full Code OSS
workbench. Do not mount the remote `cwd` as a local `file:` URI or silently use
the existing editor's narrower API as a general filesystem. Terminal and
extension host processes need a server-side, authenticated transport rooted in
the same project, with lifecycle cleanup and per-server ownership.

## Implementation gates

1. Build Code OSS from a pinned source revision and preserve its MIT and third
   party notices in the packaged app. Decide whether its workbench shares the
   Electron process or runs as a separately managed process; do not load two
   incompatible Electron runtimes into one process.
2. Implement the scoped filesystem, watch, terminal and extension-host
   transports on AgentsServer, with revision conflict handling and native-only
   authentication. Add a capability advertisement so older servers leave IDE
   mode disabled with a clear setup message.
3. Add the versioned desktop/workbench bridge above and a mode switch. Keep
   Folio mounted across mode changes so drafts, active runs and paper context
   survive. Ignore late responses from another server or disposed workbench.
4. Exercise create/edit/save/conflict, terminal, extension activation, chat
   selection, server switching, reconnect and mode switching in an isolated
   built app against a real server. Verify the actual IDE file and terminal
   locations on the server before calling the integration ready.

This is an interface contract. No IDE capability should be advertised until
its corresponding implementation and real-app acceptance gate pass.

## Composer and review follow-up (source only)

The IDE composer exposes server-discovered model and reasoning choices, using
Folio's runtime catalog helpers and chat settings transport. Workspace URI drops
insert the shared `@path` representation; `@directory/` can enumerate children.
Review changes opens the latest recorded turn's existing text modifications in
VS Code's native red/green diff editor. Accept keeps the applied content; Reject
reverses the recorded patch through a revision-checked workspace write. A changed
revision blocks Reject. New/deleted/renamed files remain manual review, and these
controls are post-edit review, not provider tool approval. Review decisions are
currently connection-local, not durable history.

Research references: [Continue's diff manager](https://github.com/continuedev/continue/blob/main/extensions/vscode/src/diff/vertical/manager.ts),
[VS Code drag data](https://github.com/microsoft/vscode/blob/main/src/vs/workbench/browser/dnd.ts),
and [Codex patch implementation](https://github.com/openai/codex/blob/main/codex-rs/apply-patch/src/lib.rs).
The implementation uses VS Code public extension APIs and the BSD-3-Clause
[jsdiff package](https://github.com/kpdecker/jsdiff); no Continue source is vendored.
Its license is included in desktop packaging.

The main composer and IDE now share `composer-runtime.ts` (including pending
next-turn settings) and `composer-chat-targets.ts` (the existing ordered/ranked
chat selector). Their message timelines share `MessageQuoteButton.tsx`, including
selection ownership checks and draft append formatting. The main renderer still
uses IPC and the IDE uses its authenticated socket; both reach AppService runtime,
chat updates and turn services. The full composer is not yet one component, and
route grant management and the broader main composer controls remain distinct.

IDE chat workspace links now open `folio-remote:` documents in the first editor
group, including parsed line/column locations. Relative and in-project absolute
paths use existing authenticated workspace read/search endpoints; bare names can
be resolved to nested files, with a picker for duplicates. Paths outside the
opened project remain unavailable. The renderer reuses Folio's workspace link
parser rather than handing file paths to the external browser.

The IDE host also mounts Folio's top-level AnswerFollowUp component. Selecting
assistant Markdown shows the same Copy/Follow up toolbar; Follow up uses the
scoped mounted-composer append channel, retaining existing and uncommitted draft
text. This host-level component is shared explicitly because it is not part of
Timeline itself.

Code OSS shields webview iframes during native workbench dragging. The custom
IDE build uses `electron/scripts/patch-ide-workbench.mjs` to forward workspace
URI drops caught by that shield only to `folio.chat`. The normal Electron build
applies this patch to discovered local Linux IDE bundles; when packaging another
Code OSS bundle, run that script against its `resources/app` directory before
signing. It verifies the expected upstream implementation and updates product
checksums. A different upstream implementation fails closed for revalidation.
The renderer reuses Folio's scoped draft append and workspace mention formatter;
the extension resolves file/directory types through the actual workspace provider.
Isolated Linux native acceptance covered files, folders with spaces, mixed
multiselect and repeat drops with system mouse input and real server transport.
