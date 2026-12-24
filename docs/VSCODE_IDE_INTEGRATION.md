# Folio IDE integration contract

Stop and prompt editing use Folio's shared Composer and turn services. The IDE
host supplies asynchronous native confirmations because webview sandboxing blocks
browser confirm dialogs. Cancellation preserves the current draft; consent is
revalidated against the mounted chat, draft and active delivery. Timeline stream
status comes from the desktop subscription and subsequent scoped sync events.
The pending prompt-revision target is persisted with the draft across reloads;
hidden revision replies retain their display/continuation fields over the bridge.
Leaving the webview for workbench commands flushes the shared composer draft
before its usual delayed save, including rapid Reload Window after typing.

The right chat pane keeps multiple project chat tabs, including chats opened
from the left list and the title-bar New Chat action. Closing a tab does not
delete the chat; the last active tab stays open. Tab order is workspace-scoped
and retained on IDE reload. A shared draft-flush handshake completes before
the authenticated session switch, preserving local draft text and references.

The composer loads the selected chat's authoritative queue and applies its
live queue events with the shared desktop reducer. Starting a queued turn
removes its row. Delete, Send now, edit, reorder and exact delivery skip use
the same server operations as the desktop composer.

When a turn ends, the remote filesystem refreshes Explorer and notifies
Code OSS about clean open project documents by file URI. This lets open
editors and the Markdown preview follow saved agent edits while dirty editors
keep their unsaved text.

The right Folio Chat title bar exposes a native plus/New Chat command. It shares
the left project list's create-and-select method, keeps project scope, and
coalesces concurrent creation requests. Reload the IDE window after installing
an updated extension manifest to register its title-bar action.

Recorded patch whitespace is preserved verbatim: a context line consisting of
one space is part of the patch, not removable formatting. Native structured
review filters the selected file before parsing other files. Failed opens emit
a native notification so errors cannot be hidden above a scrolled chat.

Every completed owning run has an automatic change-status footer, shared with
the main Folio GUI. It reads full trace pages once per scoped run revision to
recover tools omitted by compact history, and follows any published media.
The footer distinguishes a turn with shell commands and no retained file diff
from an empty change history, loading and recoverable read errors.
When AgentsServer records Git worktree changes observed during a Codex shell
turn, the footer shows their project-relative paths and line counts. These
rows can include concurrent workspace edits and have no agent patch review
actions.
The cumulative-history button is optional; it is not needed to populate each
turn's footer. Native trace reads retain recovered events for editor diff opening.

Video uses the existing session-authenticated media chunk reader, with the same
100 MiB inline bound, then plays through Folio's shared media dialog. Image
preview behavior is unchanged. Per-turn summaries merge canonical records by
path and retain structured-only files. The explicit Chat changes action scans
history plus full per-run traces on demand; it reports incomplete scans and
labels totals as recorded edits rather than net workspace changes. Each file
opens its latest recorded owning run in the native diff editor. Unrecorded shell
writes are not inferred from tool command strings.

IDE changes are summarized by file after the owning turn's final response.
Clicks open native Code OSS diffs in the first editor group, using recorded
server diffs or provider-authored structured patches from that exact chat/run.
The chat does not open a separate review overlay. Existing-file Keep/Undo uses
the original revision guard; new/deleted files support preview and manual review.

## Current implementation (2026-12-09)

The top-right button opens the selected chat in a separate Code OSS window.
The bundled `folio-agent` extension connects to Folio through an authenticated,
session-scoped local socket. Folio forwards Agent timeline events and commands,
AgentsServer workspace text-file operations, and the server terminal. Reopening
the same chat with the same workspace roots focuses its IDE through the existing
bridge, preserving the terminal. Selecting a different server in Folio keeps
existing IDEs scoped to their original servers. Changing a bound profile's
connection settings or server identity closes its bridge. The IDE's left sidebar lists unarchived chats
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
be resolved to nested files. A single exact match opens directly even if the
search reached its limit. Multiple matches use a path picker.
Folder links reveal the directory in Explorer. Trailing slashes, interior dot segments and repeated
separators are normalized before the authenticated workspace request. Paths
outside the opened project remain unavailable. The renderer reuses Folio's workspace link
parser rather than handing file paths to the external browser.

Observed changes in the Codex turn footer can open a read-only comparison
from saved workspace text snapshots. The before and after versions are scoped
to the chat and turn and remain available after later edits. Snapshot capture
works in ordinary folders and does not require a Git repository. The scan is
bounded and covers common text files in the chat's working directory. Observed
changes can include concurrent edits. Older records that contain only paths
and totals open the current workspace file if it still exists.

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

### Remote definition navigation

The bundled extension registers Python and TypeScript/JavaScript definition
providers for `folio-remote:` documents. Native F12, Peek Definition and
modifier-click forward through the authenticated local bridge to the existing
AgentsServer workspace-intelligence WebSocket. Language processes are scoped to
the opened project and released when the IDE connection closes. Navigation uses
the current unsaved document text; unrelated unsaved buffers are not synchronized.
Targets outside the project (including external dependency files) are omitted.
Pyright is installed with the AgentsServer runtime, so remote Python definition
navigation is available without a separate server setup step.
typescript-language-server must be installed in the project or on the connected
server. Missing executables surface the server's setup hint. Standalone
local-folder IDE windows use their own installed language extensions.

### Project workspace roots

IDE launch writes a native `.code-workspace` containing the project's configured
directories in their saved order. Older projects fall back to chat cwd. Remote
Explorer URIs carry absolute server paths, while the filesystem bridge fences
absolute operations to those roots and retains server authorization and revision
checks. Ctrl+J creates the bridged project terminal on first use and toggles the
panel on subsequent uses. Its explicit cwd is the first configured directory.
The mouse wheel scrolls the persistent tmux pane history. When the running
terminal application enables mouse reporting, it continues to receive wheel
events directly. Typing after scrolling returns to the live shell.

### IDE image reads

`folio-remote:` filesystem image reads request binary data through the scoped
local bridge. The desktop calls the same `workspaceMediaResponse` pipeline used
by its main media viewer, including TIFF conversion, and bounds the response
with its existing preview byte limit. The IDE decodes base64 to bytes rather
than re-encoding UTF-8 content. Workspace image links invoke the Code OSS image
editor. Binary writes remain unsupported. Actual native image editor acceptance
is pending; supported file associations remain those of Code OSS.

### Restricted multi-root workspaces

The Folio manifest declares virtual workspace support and limited untrusted
workspace support. Restricted Mode retains project browsing and chat views.
When definition navigation or a project terminal requires trust, Folio offers
the native Manage Workspace Trust action. After trusting the workspace, repeat
the original gesture or command.
The filesystem provider is registered before updating workspace folders. Chat
restoration failures are reported without preventing either view registration.


### Move files and paste code references

Move files and folders through the IDE Explorer within the opened project.
Cross-folder moves require a matching AgentsServer with absolute workspace
mutations. The server checks the source revision and moves the entry atomically
on the same filesystem. An existing destination is preserved.

Use the editor's copy shortcut on a saved workspace selection, then paste
into Folio Chat. The composer inserts an editable `@path:start-end` reference
at the caret. The clipboard still holds the copied text for other applications.
Unsaved buffers and multiple selections use ordinary text paste.
