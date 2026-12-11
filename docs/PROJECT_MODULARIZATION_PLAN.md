# v1.0.0-dev project modularization plan

Status: architecture plan only. The branch name does not change the app or
server version, publish a release, or authorize deployment. This plan covers
the maintained `server/` source, Team Hub package, Electron desktop, shared
contracts, CLI, website, IDE extension, and release tooling. Mobile work is
listed for a separately scoped mobile task; no mobile code or build is changed
here.

## 1. What is concentrated today

| Area | Current file | Approx. lines | Responsibilities to separate |
| --- | --- | ---: | --- |
| Server | `server/agent_server.py` | 102,866 | bootstrap/lifespan, 192 HTTP/WebSocket routes, auth, session/event storage, execution, provider control, workspace, jobs, Team Hub, update protocol |
| Server | `server/agentsdock_team_hub/store.py` | 16,276 | schema/migrations, teams, membership, mail, skills, attachments, grants |
| Server | `server/agentsdock_team_hub/secure_peer.py` | 11,215 | identities, crypto, peer transport, proxy validation, attachment relay |
| Server | `server/secure_peer_runtime.py` | 7,694 | connection lifecycle, health, delivery, recovery |
| Team Hub package | `team-hub/src/agentsdock_team_hub/store.py`, `secure_peer.py` | 10,407 / 8,854 | separate package copies that overlap the maintained server package; establish source and export rules before moving code |
| Desktop main | `electron/src/main/service.ts` | 9,479 | profile generations, client ownership, chats, timeline, files, terminals, Team Hub, IDE, uploads, update state |
| Desktop main | `electron/src/main/server-client.ts` | 4,162 | native HTTP/WebSocket transport and all endpoint methods |
| Desktop main | `electron/src/main/team-hub-service.ts` | 5,006 | discovery, transport choice, authorization, projection, mutation |
| Desktop renderer | `store/app-store.ts` | 5,890 | profile, chat, timeline, workspace, mail and UI state/actions |
| Desktop renderer | `components/WorkspaceEditor.tsx`, `Composer.tsx`, `Dialogs.tsx` | 6,363 / 5,208 / 4,724 | view, state transitions, persistence, keyboard handling and network commands together |
| Shared desktop contract | `shared/types.ts`, `team-network.ts` | 2,687 / 2,682 | unrelated transport types and validation rules in broad files |
| Mobile (future task) | `mobile-react/src/store/useAppStore.ts` | 4,964 | similar profile/chat/timeline state concentration |
| Swift (future task) | `Sources/ZenithDock/State/AppStore.swift` | 4,474 | legacy desktop state concentration |

Line count identifies review risk, not a requirement to split every long file.
The existing Python modules, React components, and client transports already
provide useful seams; preserve them where their ownership is clear.

## 2. Target layers and dependency direction

Use **feature packages with explicit layers**, rather than one folder per
technical noun across the whole repository:

```text
API / IPC / views  ->  application use cases  ->  domain contracts
                            |                         ^
                            v                         |
                     ports / interfaces  <-  infrastructure adapters
```

- **Domain:** identities, state machines, invariants and errors. No FastAPI,
  Electron, React, SQLite or provider SDK imports.
- **Application:** one feature's operations and transaction boundaries.
  Depends on domain and declared ports, never on global application state.
- **Adapters:** SQLite/filesystem/provider/HTTP clients and process ownership.
  Implement ports and own cleanup.
- **Presentation/transport:** FastAPI routes, Electron IPC, renderer views and
  native client serialization. Validate at entry, call an application use case,
  serialize at exit.
- **Composition:** process startup, settings, lifecycle wiring, and migration
  registration. No feature business logic.

A feature can start with fewer files. Split by independently owned state and
invariants, not by an arbitrary line limit. Ban imports from a feature's
presentation layer into another feature's internals. Cross-feature work goes
through application interfaces and a documented transaction or event.

## 3. Proposed repository structure

```text
server/
  agent_server.py                 # compatibility entry point; constructs app
  agentsdock_server/
    bootstrap/                    # config, lifespan, dependency wiring
    contracts/                    # wire schemas, errors, capability versions
    security/                     # auth, profile/server identity, grants
    chat/
      domain/                     # session, event, cursor, queue invariants
      application/                # create/open/send/archive/history use cases
      adapters/                   # SQLite, JSONL, cache, provider journal
      api.py                      # chat HTTP/WebSocket routes only
    execution/
      domain/ application/ adapters/ api.py
    providers/
      codex/ claude/ cursor/ opencode/ gemini/
    workspace/
      files/ terminal/ git/ intelligence/ ports/
    scheduling/                   # jobs, cron, admission, recovery
    team/                         # hub, mail, routes, secure peer
    sharing/                      # public and interactive shares
    updates/                      # signed metadata, handoff, installer bridge
    diagnostics/
  tests/                          # feature and cross-boundary suites
  npm/                            # existing CLI packaging remains initially

team-hub/                         # package compatibility surface; source/export
  src/agentsdock_team_hub/         # rule to be settled before deduplication
  tests/

electron/src/
  main/
    app/                           # composition, lifecycle, window ownership
    profiles/                      # identity/generation, credentials, health
    chat/                          # sessions, timeline, execution, cache
    workspace/                     # files, Git, terminal, tunnel, IDE bridge
    team/                          # Team Hub and secure peer coordination
    updates/                       # updater and package validation
    transport/                     # authenticated HTTP/WebSocket, request rules
    service.ts                     # temporary IPC-facing facade
    server-client.ts               # temporary compatibility facade
  renderer/src/features/
    profiles/ chat/ timeline/ composer/ workspace/ team/ updates/
    # each feature owns components, state slice, selectors and tests
  shared/contracts/               # split by API feature and version
  shared/types.ts                  # temporary public re-exports
  preload/                         # explicit, versioned IPC facade
  ide-extension/                   # bridge, workspace FS, chat view by feature

website/                           # static pages, shared assets and manifest
  releases/latest.json             # externally consumed manifest contract
  # split page-specific JS/CSS only where ownership is real

mobile-react/                       # future separately scoped mobile phase
Sources/                            # existing Swift targets remain separate
scripts/release/                    # move only after artifact parity is proven
benchmarks/                         # isolated performance evidence
```

Do not create separate deployable services merely to reduce file size. Keep
one server process until a real throughput or failure-isolation result
justifies a process boundary. The standalone AgentsServer repository remains a
compatibility export from this `server/` source, not an independent codebase.
The `team-hub/` package currently duplicates parts of
`server/agentsdock_team_hub/` and has its own packaging and tests. First map
which imports and releases consume each copy; then define one maintained
implementation with a tested package/export path. Do not silently replace the
installed package or Hub database migrations. The website is already a small
static site; keep its page structure unless a specific shared component or
manifest contract needs extraction.

## 4. Extraction map and order

| Phase | Existing code | First extraction | Compatibility surface |
| --- | --- | --- | --- |
| 0 — baseline | all clients/server | inventory routes, IPC names, settings/state schemas, WebSocket frames, event order; record p50/p95/p99, CPU/RSS and start/recovery | freeze golden wire/state fixtures; no behavior change |
| 1 — server shell | `agent_server.py` | `bootstrap`, `security`, `contracts`; move route registrations into feature routers while keeping `agent_server:app` | same URL, method, auth, error body, OpenAPI and lifespan ordering |
| 2 — chat ledger | session/event/history/queue blocks in `agent_server.py`, `chat_mailbox.py`, `transcript_reader.py` | `chat/domain`, `chat/application`, `chat/adapters`; explicit single-writer ledger and cursor ports | exact event sequences, receipts, import proof and recovery |
| 3 — execution/providers | turn admission, provider control and `claude_sdk_client.py`, `codex_app_server.py`, provider modules | execution use cases plus provider-specific adapters | native Codex and Claude content/lifecycle parity tested independently |
| 4 — workspace/scheduling | file/terminal/Git/intelligence routes, jobs/cron/recovery | workspace and scheduling packages | auth, cwd containment, idempotency, terminal continuity |
| 5 — Team Hub | server and `team-hub/` copies of `store.py` and `secure_peer.py`, `secure_peer_runtime.py`, `team-hub-service.ts` | map package consumers and source authority; storage repositories by aggregate; peer identity, transport and delivery; desktop team coordinator | signed grants, mTLS trust, revocation, durable mail, package imports and migrations |
| 6 — desktop main | `service.ts`, `server-client.ts` | profile manager, chat coordinator, workspace controller, transport clients; keep service/IPC facade | profile generation fences, IDE retention, stale response rejection |
| 7 — renderer/shared | large store, editor, composer, dialogs, `types.ts`, `team-network.ts` | feature slices, selectors, view subcomponents, feature contracts | no remount/draft loss, focus regressions or typing-time traffic |
| 8 — packaging/site | server npm CLI, installer/update scripts, release scripts and website manifest | separate CLI command handlers and release module layout only after runtime files stabilize; retain static website unless measured need | exact signed package metadata, legacy update bridge, download manifest and license notices |
| 9 — mobile | React Native and Swift hotspots | separate mobile proposals and acceptance | separate authorization, builds and installed-device checks |

Within each phase, extract a pure function or owned state block, add a facade
at the old import path, switch callers in small groups, then remove the facade
only after downstream packages and old-install compatibility are verified.
Avoid a mechanical move of all 100,000 lines or a simultaneous language swap.

## 5. Language boundary

The current synthetic journal benchmark favors a Rust parser, but it lacks
production receipt, cancellation and truncation semantics. Keep Python as the
server composition language during phases 1–4. Trial a **contract-complete
Rust chat-ledger scanner** behind the chat adapter port, with Python fallback
and identical output/state tests. Compare it with the current implementation
through real HTTP/WebSocket requests. Consider a Rust-owned service core only
after the ledger and execution boundaries are stable, the benefits are measured,
and the Claude Agent SDK bridge preserves native behavior. Keep Electron and
React in TypeScript. A language migration must follow module ownership; it
cannot itself establish modularity.

## 6. Required gates for every change set

1. **Contract:** compare route/IPC inventory, schemas, status/error bodies,
   authentication and capability negotiation before and after. Old clients
   must continue to work; no stored state rewrite without a reversible plan.
2. **State:** test concurrent send/cancel/switch, duplicate receipts, restart,
   failed writes, identity changes, side chats, Team Hub grants and rollback.
3. **Provider parity:** run real Codex and real Claude sessions separately;
   inspect exposed thinking, live updates, chronology and retention after
   completion/interruption against each native client.
4. **Actual app:** use `docs/APP_DEV_OPERATIONS.md`: exercise the entry point
   through the built Electron app and real server authorization. Record exact
   tested boundary and any blocked acceptance.
5. **Build/release:** type checks, focused suites, affected production builds,
   license inventory and signed update compatibility. Commit before an
   authorized release build. Source refactors do not authorize deployment,
   publication or mobile installation.
6. **Performance:** compare the same workload and result digest; report p50,
   p95, p99, CPU, peak RSS and startup/recovery. Reject a faster parser that
   changes event authority or provider content.

## 7. First reviewable change sets

1. Route/IPC/state inventory and dependency graph, with a baseline capture
   script. No runtime behavior change.
2. Extract server bootstrap/config and one cohesive diagnostics router,
   preserving `agent_server:app`. The bounded JSONL tail reader is already a
   small initial extraction.
3. Extract chat event journal read/write interfaces and their golden fixtures.
4. Split desktop `AgentServerClient` by feature while preserving its public
   facade and authenticated transport rules.
5. Split profile lifecycle from desktop `AppService`, then chat/timeline and
   workspace/IDE ownership. Verify cross-server IDE and port-tunnel retention.
6. Split renderer state by profile/chat/workspace and move editor/composer
   behavior into focused hooks and view components.

Each change set should be independently revertible. A phase is complete only
when its old facade can be removed without breaking supported clients or
installed server upgrades.
