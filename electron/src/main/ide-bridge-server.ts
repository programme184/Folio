import { normalizeProjectWorkspaces, PROJECT_WORKSPACES_PREFERENCE_KEY, projectDirectoryContains } from '../shared/project-workspaces'
import { CodeIntelligenceConnections } from './code-intelligence-connections'
import { codeIntelligenceLanguage } from '../shared/code-intelligence'
import { workspacePathForAgentFile } from '../renderer/src/lib/workspace-file-links'
import { extractStructuredToolDiff, extractUnifiedDiffSources } from '../renderer/src/lib/timeline'
import { summarizeRunChanges } from '../renderer/src/lib/code-change-summary'
import { composerRuntimeChoices } from '../shared/composer-runtime'
import { app, clipboard, nativeImage } from 'electron'
import { randomBytes, randomUUID } from 'node:crypto'
import { createServer, type Socket } from 'node:net'
import { chmod, mkdir, unlink } from 'node:fs/promises'
import { join } from 'node:path'
import type { AppService } from './service'
import { applyPatch, parsePatch, reversePatch } from 'diff'
import { runtimeEffortOptions, runtimeCatalogOptions } from '../shared/runtime-catalog'
import type { AgentFile, AppEventMap, ChatReference, Event, Session } from '../shared/types'
import type { TerminalConnection } from './server-client'
import { eventFileForSession } from '../shared/session-files'
import { isChatImagePath } from '../shared/media-url'
import { inferredFileContentType } from '../shared/file-content-type'

export interface IdeBridgeHandle {
  address: string
  secret: string
  profileId: string
  profileGeneration: number
  instanceId: string
  directories: string[]
  isCurrent(): boolean
  matchesWorkspace(session: Session): boolean
  close(): void
}

// The mounted filesystem stays pinned to the opening chat. The sidebar
// follows the desktop project, which can contain several working directories.
function projectName(session: Session): string {
  return session.folder?.trim() || 'General'
}

export function ideProjectSessions(sessions: Session[], owner: Session, includeArchived = false): Session[] {
  return sessions.filter(item => projectName(item) === projectName(owner) && (includeArchived || !item.archived))
    .sort((a, b) => (b.latest_event_at || b.updated_at || '').localeCompare(a.latest_event_at || a.updated_at || ''))
}

function pathArg(value: unknown): string {
  if (typeof value !== 'string' || value.length > 4096 || value.startsWith('/') || value.includes('\0')) {
    throw new Error('Invalid workspace path.')
  }
  return value
}

function stringArg(value: unknown, max = 2000000): string {
  if (typeof value !== 'string' || value.length > max) throw new Error('Invalid text argument.')
  return value
}

export function ideRouteReferences(value: unknown, prompt: string, sourceId: string, targets: Session[]): ChatReference[] {
  if (value === undefined) return []
  if (!Array.isArray(value) || value.length > 16) throw new Error('Invalid IDE chat references.')
  const byId = new Map(targets.map(target => [target.id, target]))
  return value.map(candidate => {
    if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) throw new Error('Invalid IDE chat reference.')
    const reference = candidate as Partial<ChatReference>
    const target = typeof reference.session_id === 'string' ? byId.get(reference.session_id) : undefined
    const start = reference.source_text_start
    const end = reference.source_text_end
    if (!target || target.id === sourceId || target.archived || reference.action !== 'route' || reference.grant_intent !== true
      || reference.target_kind !== undefined || typeof reference.display_title_snapshot !== 'string'
      || !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start! < 0 || end! <= start! || end! > prompt.length
      || prompt.slice(start, end) !== `@${reference.display_title_snapshot}`) throw new Error('The chat route is no longer valid. Select @Chat again.')
    return {
      session_id: target.id, display_title_snapshot: reference.display_title_snapshot,
      source_text_start: start!, source_text_end: end!, action: 'route', grant_intent: true
    }
  })
}

/** Recover only an existing text file; never turn a rename/delete into a write. */
export function ideReviewBefore(diff: string, path: string, after: string): string {
  const patch = parsePatch(diff).find(candidate => candidate.newFileName?.replace(/^b\//, '') === path)
  if (!patch || patch.oldFileName?.replace(/^a\//, '') !== path || !patch.hunks.length) throw new Error('This change requires manual review.')
  const before = applyPatch(after, reversePatch(patch), { fuzzFactor: 0, autoConvertLineEndings: false })
  if (before === false || applyPatch(before, patch, { fuzzFactor: 0, autoConvertLineEndings: false }) !== after) throw new Error('The file no longer matches this change.')
  return before
}

export function ideReviewPatches(source: string, selectedPath?: string, cwd?: string | null) {
  if (!source.includes('*** ')) return parsePatch(source)
  return source.split(/(?=^\*\*\* (?:Update|Add|Delete) File:)/m).flatMap(block => {
    const match = block.match(/^\*\*\* (Update|Add|Delete) File: (.+)\n([\s\S]*)/)
    if (!match) return []
    const [, kind, path, body] = match
    if (selectedPath && path !== selectedPath && workspacePathForAgentFile({ source_path: path }, cwd) !== selectedPath) return []
    // Blank context is a line containing one space. Never trim that space.
    const content = body.replace(/\n+$/, '')
    const lines = content.split('\n')
    const hunk = kind === 'Update' ? content : kind === 'Add'
      ? `@@ -0,0 +1,${lines.length} @@\n${lines.map(line => line.startsWith('+') ? line : '+' + line).join('\n')}`
      : `@@ -1,${lines.length} +0,0 @@\n${lines.map(line => line.startsWith('-') ? line : '-' + line).join('\n')}`
    return parsePatch(`--- ${kind === 'Add' ? '/dev/null' : 'a/' + path}\n+++ ${kind === 'Delete' ? '/dev/null' : 'b/' + path}\n${hunk}\n`)
  })
}

/** A single-session local bridge; no AgentsServer credential enters Code OSS. */
export async function startIdeBridge(service: AppService, session: Session, onClose?: () => void): Promise<IdeBridgeHandle> {
  const scope = service.teamHubServerScope()
  const relativeOnly = service.ideRendererContext().health?.capabilities?.workspace_files?.relative_paths_only === true
  const workspaceDirectories = (owner: Session): string[] => {
    const configured = normalizeProjectWorkspaces(service.scopedPreference(scope, PROJECT_WORKSPACES_PREFERENCE_KEY, {}))[owner.folder || '']?.directories
    return !relativeOnly && configured?.length ? configured : owner.cwd ? [owner.cwd] : []
  }
  const cleanPath = (value: string): string => {
    const normalized = value.replace(/\\/g, '/').replace(/^\/(?=[A-Za-z]:\/)/, '')
    if (normalized.includes('\0') || normalized.split('/').includes('..')) throw new Error('Path is outside the IDE project.')
    if (normalized.startsWith('//')) throw new Error('Use a path inside the IDE project.')
    const drive = /^[A-Za-z]:\//.test(normalized) ? normalized.slice(0, 3).toUpperCase() : ''
    const prefix = drive || (normalized.startsWith('/') ? '/' : '')
    return prefix + normalized.slice(prefix.length).split('/').filter(part => part && part !== '.').join('/')
  }
  const isAbsolute = (path: string): boolean => /^(\/|[A-Za-z]:\/)/.test(path)
  const within = (root: string, path: string): boolean => path === root || path.startsWith(root.endsWith('/') ? root : root + '/')
  const directories = workspaceDirectories(session).map(cleanPath)
  const cwd = cleanPath(session.cwd || '')
  const joinPath = (root: string, path: string): string => path ? root.replace(/\/$/, '') + '/' + path : root
  const absolutePath = (value: unknown): string => {
    const clean = cleanPath(stringArg(value || '', 4096))
    const path = isAbsolute(clean) ? clean : joinPath(cwd, clean)
    if (!directories.some(root => within(root, path))) throw new Error('Path is outside the IDE project.')
    return path
  }
  const relativePath = (path: string): string => {
    if (!within(cwd, path)) throw new Error('Path is outside the IDE project.')
    return path.slice(cwd.length).replace(/^\//, '')
  }
  // Explicit chat links can point to a sibling checkout under a mounted root.
  // Resolve parent segments once from the chat cwd, never from search roots.
  const chatLinkPath = (raw: string): string => {
    const path = raw.replace(/\\/g, '/')
    if (isAbsolute(path) || !path.split('/').includes('..')) return cleanPath(path)
    const root = cwd.match(/^(?:[A-Z]:)?\//)?.[0]
    if (!root || path.includes('\0')) throw new Error('Path is outside the IDE project.')
    const parts = cwd.slice(root.length).split('/').filter(Boolean)
    for (const part of path.split('/')) {
      if (part === '..') {
        if (!parts.pop()) throw new Error('Path is outside the IDE project.')
      } else if (part && part !== '.') parts.push(part)
    }
    // The absolute-link branch checks the resulting path against the mounts.
    return root + parts.join('/')
  }
  const assertMountedRoot = <T extends { root: string }>(result: T): T => {
    if (result.root !== session.cwd) throw new Error('The chat working directory changed. Reopen this IDE project.')
    return result
  }
  const entriesIn = (id: string, path: string, offset: number) => relativeOnly
    ? service.workspaceEntries(id, relativePath(path), offset, 500).then(assertMountedRoot)
    : service.absoluteWorkspaceEntries(id, path, offset, 500)
  const fileIn = (id: string, path: string) => relativeOnly
    ? service.workspaceFile(id, relativePath(path)).then(assertMountedRoot) : service.absoluteFile(id, path)
  const secret = randomBytes(32).toString('hex')
  const address = process.platform === 'win32'
    ? `\\\\.\\pipe\\folio-ide-${randomUUID()}`
    : join(app.getPath('userData'), 'ide', `${randomUUID().slice(0, 8)}.sock`)
  if (process.platform !== 'win32') await mkdir(join(app.getPath('userData'), 'ide'), { recursive: true, mode: 0o700 })
  const sockets = new Set<Socket>()
  let closed = false
  const valid = (): boolean => !closed && service.matchesProfileScope(scope.profileId, scope.profileGeneration)
  const server = createServer(socket => {
    sockets.add(socket)
    const intelligence = new CodeIntelligenceConnections()
    let authenticated = false
    let fileOwner: number | null = null
    let input = ''
    let terminal: TerminalConnection | null = null
    let currentSession = session
    const knownFiles = new Map<string, AgentFile>()
    const knownEvents = new Map<string, Event>()
    const reviews = new Map<string, { owner: string; path: string; before: string; after: string; revision: string }>()
    const projectSessions = async (): Promise<Session[]> => ideProjectSessions(await service.listSessions(), session)
    const allProjectSessions = async (): Promise<Session[]> => ideProjectSessions(await service.listSessions(), session, true)
    const managedSession = async (id: string): Promise<Session> => {
      const item = (await allProjectSessions()).find(candidate => candidate.id === id)
      if (!item) throw new Error('This chat is outside the IDE project.')
      return item
    }
    const routeTargets = async (): Promise<Session[]> => {
      const supported = service.ideChatCapabilities().targetBackends
      return (await service.listSessions()).filter(item => !item.archived && supported.includes(item.backend))
    }
    const routeCapabilities = (owner: Session): string[] => [
      ...(owner.backend === 'gemini' ? ['gemini_acp_v1'] : owner.backend === 'opencode' ? [] : ['codex_interactive_v1', 'codex_goal_steer_v1']),
      'cross_chat_handoffs_v1', 'cross_chat_handoffs_v2', 'agent_cross_chat_routes_v2', 'chat_conversation_async_route_v1'
    ]
    const clientCapabilities = (data: Record<string, unknown>, routed: boolean): string[] | undefined => {
      if (data.clientCapabilities === undefined) return routed ? routeCapabilities(currentSession) : undefined
      if (!Array.isArray(data.clientCapabilities) || data.clientCapabilities.length > 64) throw new Error('Invalid client capabilities.')
      return [...new Set(data.clientCapabilities.map(value => stringArg(value, 128)))]
    }
    const send = (value: unknown): void => { if (!socket.destroyed) socket.write(`${JSON.stringify(value)}\n`) }
    const stopObserving = service.observeIdeEvents((name, payload) => {
      if (!authenticated || !valid()) return
      if (!('profileId' in payload) || payload.profileId !== scope.profileId
        || !('profileGeneration' in payload) || payload.profileGeneration !== scope.profileGeneration) return
      if (['server:event', 'server:runtime', 'server:provider-runtime', 'server:sessions', 'server:sync', 'side-chat:changed'].includes(name) && (!('sessionId' in payload) || payload.sessionId === currentSession.id) && (!('event' in payload) || payload.event?.session_id === currentSession.id)) send({ event: 'renderer.event', data: { name, payload } })
      if (name === 'server:runtime' && 'runtimeCatalog' in payload) send({ event: 'composer.runtime', data: { sessionId: currentSession.id, runtime: composerRuntimeChoices(payload.runtimeCatalog, currentSession) } })
      if (name === 'server:event' && 'event' in payload && payload.event?.session_id === currentSession.id) {
        const event = payload.event
        if ('id' in event) knownEvents.set(event.id, event)
        send({ event: 'timelineEvent', data: event })
      }
      if (name === 'server:timeline' && 'sessionId' in payload && payload.sessionId === currentSession.id) send({ event: 'timeline', data: (payload as AppEventMap['server:timeline']).snapshot })
      if (name === 'server:files' && 'sessionId' in payload && payload.sessionId === currentSession.id && 'files' in payload) {
        const { sessionId, files } = payload as AppEventMap['server:files']
        for (const file of files) knownFiles.set(file.id, file)
        send({ event: 'files.changed', data: { sessionId, files } })
      }
      if (name === 'server:sessions' && 'sessions' in payload) {
        const current = payload.sessions.find(item => item.id === currentSession.id)
        if (current) { currentSession = current; send({ event: 'session', data: current }) }
        send({ event: 'sessions', data: ideProjectSessions(payload.sessions, session, true) })
        const supported = service.ideChatCapabilities().targetBackends
        send({ event: 'routeTargets', data: payload.sessions.filter(item => !item.archived && supported.includes(item.backend)) })
      }
      if (name === 'server:connection' && 'connected' in payload) send({ event: 'connection', data: payload.connected })
    })
    const cleanup = (): void => { intelligence.closeOwner(0); terminal?.close(); terminal = null; stopObserving(); sockets.delete(socket) }
    socket.on('close', cleanup)
    socket.on('error', () => socket.destroy())
    socket.on('close', () => { if (fileOwner !== null) service.releaseIdeFileOwner(fileOwner) })
    const chatFile = async (fileId: string): Promise<AgentFile> => {
      const owner = currentSession.id
      let file = knownFiles.get(fileId)
      if (!file) {
        for (const event of knownEvents.values()) {
          if (event.session_id !== owner) continue
          const attached = eventFileForSession(event)
          if (attached?.id === fileId) { file = attached; break }
        }
      }
      for (let offset = 0; !file && offset < 2000;) {
        const page = await service.listFiles(owner, offset, 200)
        if (currentSession.id !== owner) throw new Error('The selected chat changed.')
        for (const item of page.files) knownFiles.set(item.id, item)
        file = knownFiles.get(fileId)
        if (!page.has_more || !page.files.length) break
        offset += page.files.length
      }
      if (!file || currentSession.id !== owner) throw new Error('This file is unavailable in the selected chat.')
      return file
    }
    const dispatch = async (op: string, data: Record<string, unknown>): Promise<unknown> => {
      if (!valid()) throw new Error('The Folio server or profile changed. Reopen this IDE window.')
      switch (op) {
        case 'intelligence.status': return service.workspaceIntelligenceStatus(scope, session.id)
        case 'intelligence.connect': {
          const id = stringArg(data.connectionId, 128)
          const language = codeIntelligenceLanguage(data.language)
          await intelligence.connect(0, scope, session.id, id, language,
            () => service.workspaceIntelligenceSocket(scope, session.id, language),
            event => { if (valid()) send({ event: 'intelligence', data: event }) })
          if (socket.destroyed || !valid()) intelligence.closeOwner(0)
          return null
        }
        case 'intelligence.send':
          intelligence.send(0, scope, session.id, stringArg(data.connectionId, 128), stringArg(data.message))
          return null
        case 'intelligence.disconnect':
          intelligence.disconnect(0, scope, session.id, stringArg(data.connectionId, 128))
          return null
        case 'context': return { directories, session: currentSession, sessions: await allProjectSessions(), routeTargets: await routeTargets(), capabilities: service.ideChatCapabilities(), renderer: service.ideRendererContext(), profileId: scope.profileId, profileGeneration: scope.profileGeneration }
        case 'sessions': return allProjectSessions()
        case 'session.create': {
          const template = currentSession
          const created = await service.createSession({ title: 'New chat', folder: template.folder || 'General', cwd: session.cwd || '', backend: template.backend,
            ...(template.model ? { model: template.model } : {}), ...(template.effort ? { effort: template.effort } : {}),
            ...(template.codex_provider ? { codex_provider: template.codex_provider } : {}),
            ...(template.provider_connection ? { provider_connection: template.provider_connection } : {}) })
          if (!valid()) throw new Error('The Folio server changed.')
          return created
        }
        case 'session.update': {
          const target = await managedSession(stringArg(data.sessionId, 128))
          const field = stringArg(data.field, 32)
          if (field === 'title') {
            const title = stringArg(data.value, 255).trim()
            if (!title) throw new Error('Chat name cannot be empty.')
            return service.updateSession(target.id, { title }, scope)
          }
          if (field === 'pinned') return service.updateSession(target.id, { pinned: !target.pinned }, scope)
          if (field === 'archived') return service.updateSession(target.id, { archived: !target.archived }, scope)
          throw new Error('Unsupported chat change.')
        }
        case 'session.fork': {
          const target = await managedSession(stringArg(data.sessionId, 128))
          if (target.archived) throw new Error('Archived chats cannot be forked.')
          return service.forkSession(target.id)
        }
        case 'session.delete': {
          const target = await managedSession(stringArg(data.sessionId, 128))
          if (target.id === currentSession.id && (await projectSessions()).length <= 1) throw new Error('Create another project chat before deleting the selected chat.')
          return service.removeSession(target.id)
        }
        case 'session.read': {
          const target = await managedSession(stringArg(data.sessionId, 128))
          return data.unread === true ? service.markUnread(target.id) : service.markRead(target.id)
        }
        case 'select': {
          const sessionId = stringArg(data.sessionId, 128)
          const selected = (await projectSessions()).find(item => item.id === sessionId)
          if (!selected || !valid()) throw new Error('This chat is not in the IDE project or the Folio server changed.')
          if (selected.id !== currentSession.id) { terminal?.close(); terminal = null; currentSession = selected; knownFiles.clear(); knownEvents.clear() }
          send({ event: 'session', data: currentSession })
          return currentSession
        }
        case 'review.summary': {
          const owner = currentSession.id
          const snapshot = await service.openTimeline(owner, true)
          const events = new Map(snapshot.events.map(event => [event.id, event]))
          let more = snapshot.hasMoreEvents, before = snapshot.nextTimelineBefore ?? Math.min(...snapshot.events.map(event => event.seq))
          for (let pageNo = 0; more && pageNo < 200 && events.size < 100000; pageNo++) {
            if (!valid() || currentSession.id !== owner) throw new Error('The selected chat changed.')
            const page = await service.olderTimeline(owner, before, 500, false)
            const next = page.next_semantic_before ?? page.next_before ?? Math.min(...page.events.map(event => event.seq))
            if (!page.events.length || next >= before) throw new Error('Could not complete chat change history. Try again.')
            for (const event of page.events) events.set(event.id, event)
            before = next; more = page.has_more === true
          }
          if (!valid() || currentSession.id !== owner) throw new Error('The selected chat changed.')
          // Semantic history retains turn boundaries but can omit older tools.
          // Fetch each owning run's full trace before claiming a complete scan.
          const anchors = new Map<string, number>()
          for (const event of events.values()) if (event.run_id) anchors.set(event.run_id, Math.min(anchors.get(event.run_id) ?? event.seq, event.seq))
          let budget = 200
          for (const [runId, anchor] of anchors) {
            let after = 0, traceMore = true
            while (traceMore && budget-- > 0 && events.size < 100000) {
              if (!valid() || currentSession.id !== owner) throw new Error('The selected chat changed.')
              const page = await service.timelineTrace(owner, runId, anchor, after, 500)
              for (const event of page.events) if (event.session_id === owner && event.run_id === runId) events.set(event.id, event)
              traceMore = page.has_more
              if (traceMore && (!page.next_after || page.next_after <= after)) throw new Error('Incomplete run trace. Try again.')
              after = page.next_after ?? after
            }
            if (traceMore) more = true
          }
          if (!valid() || currentSession.id !== owner) throw new Error('The selected chat changed.')
          const ordered = [...events.values()].sort((a, b) => a.seq - b.seq)
          for (const event of ordered) knownEvents.set(event.id, event)
          return { targets: summarizeRunChanges(ordered, owner, currentSession.cwd), complete: !more }
        }
        case 'review.preview':
        case 'review.open': {
          const owner = currentSession.id
          const runId = stringArg(data.runId, 128)
          const events = [...knownEvents.values()].filter(event => event.session_id === owner && event.run_id === runId)
          if (!events.length) throw new Error('This change is not in the selected chat.')
          if (op === 'review.preview' && data.observed === true) {
            const path = pathArg(data.path)
            if (!events.some(event => event.type === 'workspace_changes_observed'
              && event.diff_files?.some(file => file.path === path && file.snapshot))) {
              throw new Error('This snapshot is not in the selected turn.')
            }
            const comparison = await service.observedTurnFile(owner, runId, path)
            if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
            return [{ id: randomUUID(), path, ...comparison, reviewable: false }]
          }
          const canonical = events.some(event => event.type === 'code_diff')
          const structured = extractStructuredToolDiff(events)
          if (!canonical && op !== 'review.preview') throw new Error('No recorded diff is available for this turn.')
          const diff = canonical ? await service.codeDiff(owner, runId) : structured
          const legacy = !canonical && !structured
          const selectedPath = op === 'review.preview' && typeof data.path === 'string' ? data.path : undefined
          const patches = legacy ? extractUnifiedDiffSources(events).flatMap(source => {
            try { return ideReviewPatches(source, selectedPath, currentSession.cwd) }
            catch { return [] }
          }) : ideReviewPatches(diff, selectedPath, currentSession.cwd)
          const result = []
          for (const patch of patches) {
            if (op === 'review.preview') {
              if (!patch.hunks.length) continue
              const rawPath = (patch.newFileName === '/dev/null' ? patch.oldFileName : patch.newFileName)?.replace(/^[ab]\//, '')
              if (!rawPath) continue
              const path = /^(\/|[A-Za-z]:[\\/])/.test(rawPath) ? workspacePathForAgentFile({ source_path: rawPath }, currentSession.cwd) : rawPath
              if (!path) throw new Error('The changed file is outside this workspace.')
              if (data.path && data.path !== rawPath && data.path !== path) continue
              let before: string | false, after: string | false, revision: string | null = null
              if (patch.newFileName === '/dev/null') {
                after = ''; before = applyPatch('', reversePatch(patch))
              } else if (patch.oldFileName === '/dev/null') {
                before = ''; after = applyPatch('', patch)
              } else {
                const file = await service.workspaceFile(owner, pathArg(path))
                if (!legacy) revision = file.revision
                after = file.content
                before = applyPatch(after, reversePatch(patch), { fuzzFactor: 0, autoConvertLineEndings: false })
              }
              if (before === false || after === false) throw new Error('The file changed after this recorded diff. Its original comparison is unavailable.')
              if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
              const id = randomUUID()
              if (revision) reviews.set(id, { owner, path, before, after, revision })
              result.push({ id, path, before, after, reviewable: Boolean(revision) })
              continue
            }
            const path = patch.newFileName?.replace(/^b\//, '')
            if (!path || path === '/dev/null' || patch.oldFileName?.replace(/^a\//, '') !== path) continue
            const file = await service.workspaceFile(owner, pathArg(path))
            let before: string
            try { before = ideReviewBefore(diff, path, file.content) } catch { continue }
            if (currentSession.id !== owner) throw new Error('The selected chat changed.')
            const id = randomUUID()
            reviews.set(id, { owner, path, before, after: file.content, revision: file.revision })
            result.push({ id, path, before, after: file.content })
          }
          return result
        }
        case 'review.decide': {
          const id = stringArg(data.reviewId, 128)
          const review = reviews.get(id)
          if (!review || review.owner !== currentSession.id) throw new Error('This review is no longer active.')
          if (data.accept !== true) {
            const file = await service.workspaceFile(review.owner, review.path)
            if (file.revision !== review.revision || file.content !== review.after) throw new Error('The file changed after review. Reopen the diff before rejecting.')
            if (currentSession.id !== review.owner) throw new Error('The selected chat changed.')
            await service.writeWorkspaceFile(review.owner, review.path, review.before, review.revision)
          }
          reviews.delete(id)
          return true
        }
        case 'renderer.api': {
          const owner = currentSession.id
          if (data.sessionId !== owner) throw new Error('The selected chat changed.')
          const args = Array.isArray(data.args) ? data.args : []
          switch (data.method) {
            case 'context': return { ...service.ideRendererContext(owner), session: currentSession, sessions: await routeTargets(), profileId: scope.profileId, profileGeneration: scope.profileGeneration, serverIdentity: scope.serverIdentity, draft: service.scopedPreference(scope, 'draft:' + owner, ''), chatReferences: service.scopedPreference(scope, 'draft-chat-references:' + owner, []) }
            case 'sideChat.read': return service.readSyncedSideChat(scope, owner)
            case 'sideChat.submit': return service.submitSyncedSideChat(scope, owner, args[0] as Parameters<AppService['submitSyncedSideChat']>[2])
            case 'sideChat.stop': return service.stopSyncedSideChat(scope, owner, stringArg(args[0], 128))
            case 'sideChat.clear': return service.clearSyncedSideChat(scope, owner, stringArg(args[0], 128))
            case 'sideChat.ask': return service.askSideQuestion(scope, owner, args[0] as Parameters<AppService['askSideQuestion']>[2])
            case 'sideChat.cancel': return service.cancelSideQuestion(scope, owner, stringArg(args[0], 128))
            case 'sideChat.close': return service.closeSideChat(scope, owner, stringArg(args[0], 128))
            case 'preference.get':
            case 'preference.set': {
              const key = stringArg(args[0], 256)
              if (!['draft:', 'draft-chat-references:', 'draft-team-references:', 'draft-prompt-revision:'].some(prefix => key === prefix + owner)) throw new Error('This preference is outside the selected chat.')
              if (data.method === 'preference.get') return service.scopedPreference(scope, key, args[1])
              return service.putScopedPreference(scope, key, args[1])
            }
            case 'runtime': return service.runtime(args[0] === true)
            case 'session.update': {
              const patch = args[0] as Record<string, unknown>
              const allowed = new Set(['model', 'effort', 'ask_only', 'system_prompt', 'codex_approval_policy', 'codex_sandbox_mode', 'codex_permission_profile', 'codex_approvals_reviewer', 'claude_permission_mode', 'cursor_permission_mode', 'provider_jobs_access'])
              if (!patch || Object.keys(patch).some(key => !allowed.has(key))) throw new Error('This setting must be changed in Folio.')
              return service.updateSession(owner, patch, scope)
            }
            case 'session.read': return service.markRead(owner)
            case 'session.reload': return service.reloadProvider(owner)
            case 'codex.load': return service.loadCodexThread(owner)
            case 'workspace.chatImage': {
              const path = args[0]
              if (!isChatImagePath(path)) throw new Error('Invalid chat image path.')
              const bytes = await service.ideWorkspaceImageBytes(scope, owner, path)
              if (!valid() || currentSession.id !== owner) throw new Error('The selected chat changed.')
              const type = inferredFileContentType(path)
              return 'data:' + (type === 'image/tiff' ? 'image/png' : type) + ';base64,' + Buffer.from(bytes).toString('base64')
            }
            case 'workspace.search': return service.workspaceSearch(owner, stringArg(args[0] ?? '', 1024), Math.min(100, Number(args[1]) || 100))
            case 'codex.runtime': return service.codexRuntime(owner)
            case 'claude.runtime': return service.claudeRuntime(owner)
            case 'commands': return service.providerCommands(owner, args[0] === true)
            case 'routes': return service.agentHandoffRoutes(scope, owner)
            case 'queue': return service.queue(owner)
            case 'queue.remove': return service.removeQueued(owner, stringArg(args[0], 128))
            case 'queue.runNow': return service.runQueuedNow(owner, stringArg(args[0], 128))
            case 'queue.move': {
              if (args[1] !== 'up' && args[1] !== 'down') throw new Error('Invalid queue direction.')
              return service.moveQueued(owner, stringArg(args[0], 128), args[1], args[2] == null ? undefined : stringArg(args[2], 128))
            }
            case 'queue.update': {
              const [id, text, chatReferences, capabilities, teamReferences, revision] = args
              const queuedId = stringArg(id, 128)
              const prompt = stringArg(text, 200000)
              if (teamReferences != null && (!Array.isArray(teamReferences) || teamReferences.length)) {
                throw new Error('Team references must currently be edited from Folio.')
              }
              if (revision != null && (typeof revision !== 'number' || !Number.isSafeInteger(revision) || revision < 0)) {
                throw new Error('Invalid queued message revision.')
              }
              const references = chatReferences == null ? undefined : ideRouteReferences(chatReferences, prompt, owner, await routeTargets())
              if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
              return service.updateQueued(owner, queuedId, prompt, references,
                clientCapabilities({ clientCapabilities: capabilities ?? undefined }, Boolean(references?.length)),
                teamReferences == null ? undefined : [], revision ?? undefined)
            }
            case 'queue.skipCrossChatDelivery': {
              const identity = args[1]
              if (!identity || typeof identity !== 'object' || Array.isArray(identity)) throw new Error('Invalid queued delivery identity.')
              const values = identity as Record<string, unknown>
              const fields = ['cross_chat_envelope_id', 'cross_chat_exchange_id', 'cross_chat_exchange_leg_id', 'secure_peer_envelope_id'] as const
              return service.skipQueuedCrossChatDelivery(owner, stringArg(args[0], 128), Object.fromEntries(
                fields.filter(field => values[field] != null).map(field => [field, stringArg(values[field], 128)])
              ))
            }
            case 'timeline.index': return service.timelineIndex(owner)
            case 'timeline.around': {
              const page = await service.timelineAround(owner, Number(args[0]), Math.min(500, Number(args[1]) || 100))
              if (currentSession.id !== owner) throw new Error('The selected chat changed.')
              for (const event of page.events) knownEvents.set(event.id, event)
              return page
            }
            case 'timeline.older': {
              const page = await service.olderTimeline(owner, Number(args[0]), Math.min(500, Number(args[1]) || 100), args[2] !== true)
              if (currentSession.id !== owner) throw new Error('The selected chat changed.')
              for (const event of page.events) knownEvents.set(event.id, event)
              return page
            }
            case 'timeline.find': return service.findTimelineEvent(owner, stringArg(args[0], 128))
            case 'timeline.search': return service.searchTimeline(owner, stringArg(args[0], 1024), Math.min(100, Number(args[1]) || 40))
            case 'file.event': { const file = await chatFile(stringArg(args[0], 128)); return service.fileEvent(owner, file.id) }
            case 'pin.put': {
              const item = args[0] as Parameters<AppService['putPin']>[1]
              if (!item || item.sessionId !== owner) throw new Error('This pin is not in the selected chat.')
              if (item.kind === 'message' && (!item.eventId || !knownEvents.has(item.eventId))) throw new Error('This message is unavailable.')
              if (item.kind === 'file') await chatFile(stringArg(item.fileId, 128))
              if (currentSession.id !== owner) throw new Error('The selected chat changed.')
              return service.putPin(scope, item)
            }
            case 'pin.remove': return service.removePin(scope, owner, stringArg(args[0], 256))
            case 'trace': {
              const runId = stringArg(args[0], 128)
              if (![...knownEvents.values()].some(event => event.session_id === owner && event.run_id === runId)) throw new Error('This run is not in the selected chat.')
              const page = await service.timelineTrace(owner, runId, Number(args[1]), Number(args[2]) || 0, Math.min(500, Number(args[3]) || 100))
              if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
              for (const event of page.events) if (event.session_id === owner && event.run_id === runId) knownEvents.set(event.id, event)
              return page
            }
            case 'diff': {
              const runId = stringArg(args[0], 128)
              if (![...knownEvents.values()].some(event => event.run_id === runId && event.session_id === owner)) throw new Error('This run is not in the selected chat.')
              return service.codeDiff(owner, runId)
            }
            case 'file.stageImage': {
              const encoded = stringArg(args[0], 45000000)
              const bytes = Buffer.from(encoded, 'base64')
              fileOwner ??= service.createIdeFileOwner()
              return service.stageClipboardImage(fileOwner, Uint8Array.from(bytes).buffer, stringArg(args[1], 255), stringArg(args[2], 100))
            }
            case 'file.upload': {
              if (fileOwner === null || !Array.isArray(args[0]) || args[0].some(path => typeof path !== 'string')) throw new Error('Select images again before uploading.')
              const uploaded = await service.uploadFiles(fileOwner, owner, args[0])
              if (currentSession.id !== owner) throw new Error('The selected chat changed.')
              for (const file of uploaded) knownFiles.set(file.id, file)
              return uploaded
            }
            case 'file.preview': { const file = await chatFile(stringArg(args[0], 128)); const bytes = await service.filePreviewBytes(owner, file.id); return Buffer.from(bytes).toString('base64') }
            case 'file.copyImage': {
              const file = await chatFile(stringArg(args[0], 128))
              const bytes = await service.filePreviewBytes(owner, file.id)
              if (currentSession.id !== owner) throw new Error('The selected chat changed.')
              const image = nativeImage.createFromBuffer(Buffer.from(bytes))
              if (image.isEmpty()) throw new Error('This file is not a supported image.')
              clipboard.writeImage(image)
              return true
            }
            case 'clipboard.write': clipboard.writeText(stringArg(args[0])); return true
            default: throw new Error('This IDE action is not connected: ' + String(data.method))
          }
        }
        case 'composer.runtime': { const owner = currentSession; const catalog = await service.runtime(data.refresh === true); if (currentSession.id !== owner.id) throw new Error('The selected chat changed.'); return composerRuntimeChoices(catalog, currentSession) }
        case 'models': {
          const catalog = await service.runtime()
          const owner = currentSession
          return composerRuntimeChoices(catalog, owner).models
        }
        case 'model.select': {
          const owner = currentSession
          const model = stringArg(data.model, 256)
          const catalog = await service.runtime()
          const choices = composerRuntimeChoices(catalog, owner).models
          if (!choices.some(choice => choice.value === model && !choice.locked)) throw new Error('This model is unavailable. Refresh the model list.')
          if (currentSession.id !== owner.id) throw new Error('The selected chat changed.')
          const updated = await service.updateSession(owner.id, { model: model || null }, scope)
          if (currentSession.id !== owner.id) return updated
          currentSession = updated
          send({ event: 'session', data: currentSession })
          return currentSession
        }
        case 'efforts': { const catalog = await service.runtime(); const owner = currentSession; return runtimeEffortOptions(catalog, owner.backend, owner.model, owner.effort, owner.provider_connection === 'custom' ? 'custom' : owner.codex_provider, owner.provider_connection_catalog ?? owner.codex_provider_catalog) }
        case 'effort.select': {
          const owner = currentSession
          const effort = stringArg(data.effort, 128)
          const catalog = await service.runtime()
          const choices = runtimeEffortOptions(catalog, owner.backend, owner.model, owner.effort, owner.provider_connection === 'custom' ? 'custom' : owner.codex_provider, owner.provider_connection_catalog ?? owner.codex_provider_catalog)
          if (!choices.some(choice => choice.value === effort && !choice.locked)) throw new Error('This reasoning setting is unavailable.')
          if (currentSession.id !== owner.id) throw new Error('The selected chat changed.')
          const updated = await service.updateSession(owner.id, { effort: effort || null }, scope)
          if (currentSession.id !== owner.id) return updated
          currentSession = updated
          send({ event: 'session', data: currentSession })
          return currentSession
        }
        case 'entries': return entriesIn(session.id, absolutePath(data.path), Number(data.offset) || 0)
        case 'file.resolve': {
          const owner = currentSession.id
          const raw = stringArg(data.path, 4096)
          const path = chatLinkPath(raw)
          const directoryLink = /[\\/]$/.test(raw)
          const allowed = (kind: string) => kind === 'directory' || (!directoryLink && kind === 'file')
          const resolveEntry = async (absolute: string) => {
            if (!directories.some(root => within(root, absolute))) return null
            try {
              if (directories.includes(absolute)) {
                await entriesIn(owner, absolute, 0)
                return { path: absolute, kind: 'directory' }
              }
              const slash = absolute.lastIndexOf('/')
              const parent = absolute.slice(0, slash + 1)
              const name = absolute.slice(slash + 1)
              for (let offset = 0; ; ) {
                const page = await entriesIn(owner, cleanPath(parent), offset)
                const entry = page.entries.find(entry => entry.name === name && allowed(entry.kind))
                if (entry) return { path: absolute, kind: entry.kind }
                if (!page.has_more || !page.entries.length) return null
                offset += page.entries.length
              }
            } catch (error) {
              if (/not found|does not exist|404|enoent/i.test(error instanceof Error ? error.message : String(error))) return null
              throw error
            }
          }
          const checked = <T>(result: T): T => {
            if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
            return result
          }
          if (!raw.trim()) throw new Error('Invalid workspace reference.')
          if (isAbsolute(path)) {
            const entry = checked(await resolveEntry(absolutePath(path)))
            if (entry) return [entry]
          } else {
            const direct = checked(await resolveEntry(joinPath(cwd, path)))
            if (direct) return [direct]
            const matches = checked(await Promise.all(directories.filter(root => root !== cwd)
              .map(root => resolveEntry(joinPath(root, path))))).flatMap(entry => entry ? [entry] : [])
            if (matches.length) return matches
            if (path && directories.some(root => within(root, cwd))) {
              const page = checked(await service.workspaceSearch(owner, path, 100))
              const suffix = path.toLowerCase()
              const found = new Map<string, { path: string; kind: string }>()
              for (const entry of page.entries) {
                if (!allowed(entry.kind)) continue
                const candidate = cleanPath(entry.path)
                if (candidate.toLowerCase() !== suffix && !candidate.toLowerCase().endsWith('/' + suffix)) continue
                const absolute = isAbsolute(candidate) ? candidate : joinPath(cwd, candidate)
                if (directories.some(root => within(root, absolute))) found.set(absolute, { path: absolute, kind: entry.kind })
              }
              if (found.size) {
                const entries = [...found.values()]
                return page.truncated ? entries.map(entry => ({ ...entry, incomplete: true })) : entries
              }
              if (page.truncated) throw new Error('No matching path was found before the workspace search limit. Use the full path.')
            }
          }
          throw new Error(directoryLink ? 'This folder was not found in the IDE project.' : 'This path was not found in the IDE project.')
        }
        case 'image': {
          const bytes = await service.ideWorkspaceImageBytes(scope, session.id, absolutePath(data.path))
          if (!valid()) throw new Error('The Folio server changed.')
          return { data: Buffer.from(bytes).toString('base64') }
        }
        case 'workspace.video': {
          const path = absolutePath(data.path)
          if (!inferredFileContentType(path).startsWith('video/')) throw new Error('Expected a workspace video.')
          if (relativeOnly) throw new Error('This AgentsServer does not support workspace video previews.')
          const chunk = await service.ideWorkspaceVideoChunk(scope, session.id, path, Number(data.offset))
          if (!valid()) throw new Error('The Folio server changed.')
          return chunk
        }
        case 'file': return fileIn(session.id, absolutePath(data.path))
        case 'write': {
          const path = absolutePath(data.path)
          const content = stringArg(data.content), revision = stringArg(data.revision, 128)
          return relativeOnly ? service.writeWorkspaceFile(session.id, relativePath(path), content, revision).then(assertMountedRoot)
            : service.writeAbsoluteFile(session.id, path, content, revision)
        }
        case 'create': return service.createAbsoluteWorkspaceEntry(session.id, absolutePath(data.path), data.kind === 'directory' ? 'directory' : 'file')
        case 'move': {
          const source = absolutePath(data.path)
          const destination = absolutePath(data.destination)
          if (relativeOnly) throw new Error('Moving files requires an AgentsServer with absolute workspace mutations.')
          if (directories.some(root => root.replace(/\\/g, '/').replace(/\/+$/, '') === source
            || root.replace(/\\/g, '/').replace(/\/+$/, '') === destination)) throw new Error('Project roots cannot be moved or replaced.')
          return service.moveAbsoluteWorkspaceEntry(session.id, source, destination, stringArg(data.revision, 128))
        }
        case 'rename': return service.renameAbsoluteWorkspaceEntry(session.id, absolutePath(data.path), stringArg(data.name, 255), stringArg(data.revision, 128))
        case 'delete': return service.removeAbsoluteWorkspaceEntry(session.id, absolutePath(data.path), stringArg(data.revision, 128), data.recursive === true)
        case 'timeline': {
          const snapshot = await service.openTimeline(currentSession.id, true)
          if (snapshot.session.id !== currentSession.id) throw new Error('The selected chat changed.')
          for (const file of snapshot.files) knownFiles.set(file.id, file)
          for (const event of snapshot.events) knownEvents.set(event.id, event)
          return snapshot
        }
        case 'older': {
          const before = Number(data.before)
          if (!Number.isSafeInteger(before) || before <= 0) throw new Error('Invalid timeline cursor.')
          const page = await service.olderTimeline(currentSession.id, before)
          for (const event of page.events) knownEvents.set(event.id, event)
          return { ...page, sessionId: currentSession.id }
        }
        case 'pins.list': return service.pins(scope, currentSession.id)
        case 'pins.toggle': {
          const owner = currentSession.id
          const eventId = stringArg(data.eventId, 128)
          const event = knownEvents.get(eventId)
          if (!event || event.session_id !== owner) throw new Error('This message is unavailable for pinning.')
          const pinId = `message:${eventId}`
          const pins = await service.pins(scope, owner)
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (pins.some(item => item.id === pinId)) return service.removePin(scope, owner, pinId)
          return service.putPin(scope, {
            id: pinId, sessionId: owner, kind: 'message', eventId,
            title: stringArg(data.title, 256), body: stringArg(data.body, 200000),
            subtitle: typeof event.ts === 'string' ? event.ts : '', createdAt: Date.now()
          })
        }
        case 'media.read': {
          const owner = currentSession.id
          if (data.sessionId !== owner) throw new Error('The selected chat changed.')
          const file = await chatFile(stringArg(data.fileId, 128))
          const chunk = await service.ideMediaChunk(owner, file, Number(data.offset))
          if (currentSession.id !== owner || !valid()) throw new Error('The selected chat changed.')
          return chunk
        }
        case 'media.save': {
          const file = await chatFile(stringArg(data.fileId, 128))
          return service.saveFile(currentSession.id, file)
        }
        case 'send': {
          const owner = currentSession.id
          if (data.sessionId && data.sessionId !== owner) throw new Error('The selected chat changed.')
          if (Array.isArray(data.teamReferences) && data.teamReferences.length || data.skillSelection) throw new Error('Team and skill selections must currently be sent from Folio.')
          const prompt = stringArg(data.prompt, 200000)
          const references = ideRouteReferences(data.chatReferences, prompt, owner, await routeTargets())
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (references.length && !service.ideChatCapabilities().routeHints) throw new Error('Cross-chat routes are unavailable on this server.')
          return service.sendTurn({ sessionId: owner, prompt, fileIds: Array.isArray(data.fileIds) ? data.fileIds.map(id => { const fileId = stringArg(id, 128); if (!knownFiles.has(fileId)) throw new Error('This attachment is not in the selected chat.'); return fileId }) : [], chatReferences: references,
            model: typeof data.model === 'string' ? stringArg(data.model, 256) : undefined, effort: typeof data.effort === 'string' ? stringArg(data.effort, 128) : undefined,
            clientCapabilities: clientCapabilities(data, references.length > 0),
            displayPrompt: typeof data.displayPrompt === 'string' ? stringArg(data.displayPrompt, 200000) : undefined,
            promptRevisionReply: data.promptRevisionReply === true,
            clientRequestId: stringArg(data.requestId, 128) })
        }
        case 'revise': {
          const owner = currentSession.id
          if (!service.ideChatCapabilities().promptRevision) throw new Error('Prompt editing is unavailable on this server.')
          const eventId = stringArg(data.eventId, 128)
          const original = knownEvents.get(eventId)
          if (!original || original.session_id !== owner || original.type !== 'turn_started' || original.provider_generated === true) throw new Error('This prompt is unavailable for editing.')
          if (Array.isArray(data.teamReferences) && data.teamReferences.length || data.skillSelection) throw new Error('Team and skill selections must currently be sent from Folio.')
          const prompt = stringArg(data.prompt, 200000)
          const references = ideRouteReferences(data.chatReferences, prompt, owner, await routeTargets())
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (references.length && !service.ideChatCapabilities().routeHints) throw new Error('Cross-chat routes are unavailable on this server.')
          const fileIds = (Array.isArray(data.fileIds) ? data.fileIds : original.file_ids ?? []).map(id => stringArg(id, 128))
          for (const id of fileIds) await chatFile(id)
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          return service.revisePrompt({ sessionId: owner, eventId, prompt, fileIds, chatReferences: references,
            teamReferences: prompt === original.prompt ? original.team_references ?? [] : [],
            clientCapabilities: clientCapabilities(data, references.length > 0) ?? [] })
        }
        case 'stop': return service.stopTurn(currentSession.id)
        case 'terminal.open': {
          terminal?.close()
          terminal = service.openIdeTerminal(scope.profileId, scope.profileGeneration, currentSession.id,
            Math.max(1, Math.min(500, Number(data.columns) || 80)), Math.max(1, Math.min(300, Number(data.rows) || 24)),
            (text, receipt) => send({ event: 'terminal.data', data: { text, receipt } }),
            state => send({ event: 'terminal.state', data: state }), directories[0])
          return true
        }
        case 'terminal.write': terminal?.write(stringArg(data.text, 65536)); return true
        case 'terminal.scroll': {
          if (typeof data.lines !== 'number' || !Number.isSafeInteger(data.lines)) throw new Error('Invalid terminal scroll.')
          terminal?.scroll(data.lines)
          return true
        }
        case 'terminal.resize': terminal?.resize(Math.max(1, Math.min(500, Number(data.columns) || 80)), Math.max(1, Math.min(300, Number(data.rows) || 24))); return true
        case 'terminal.ack': {
          const receipt = data.receipt
          if (receipt && typeof receipt === 'object' && 'streamId' in receipt && 'offset' in receipt
            && typeof receipt.streamId === 'string' && typeof receipt.offset === 'number') terminal?.acknowledge({ streamId: receipt.streamId, offset: receipt.offset })
          return true
        }
        case 'terminal.close': terminal?.close(); terminal = null; return true
        default: throw new Error('Unsupported IDE bridge operation.')
      }
    }
    socket.on('data', chunk => {
      input += chunk.toString('utf8')
      if (input.length > 48000000) { socket.destroy(); return }
      for (let index = input.indexOf('\n'); index >= 0; index = input.indexOf('\n')) {
        const line = input.slice(0, index)
        input = input.slice(index + 1)
        let message: Record<string, unknown>
        try { message = JSON.parse(line) as Record<string, unknown> }
        catch { socket.destroy(); return }
        const id = message.id
        if (!Number.isSafeInteger(id) || typeof message.op !== 'string') { socket.destroy(); return }
        if (!authenticated) {
          if (message.op !== 'hello' || message.secret !== secret) { socket.destroy(); return }
          authenticated = true
          send({ id, ok: true, result: true })
          continue
        }
        const data = message.data && typeof message.data === 'object' && !Array.isArray(message.data)
          ? message.data as Record<string, unknown> : {}
        void dispatch(message.op, data).then(result => send({ id, ok: true, result }), error => send({ id, ok: false, error: error instanceof Error ? error.message : String(error) }))
      }
    })
  })
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject)
    server.listen(address, () => { server.off('error', reject); resolve() })
  })
  if (process.platform !== 'win32') await chmod(address, 0o600)
  let stopScopeWatch: (() => void) | null = null
  const handle: IdeBridgeHandle = { address, secret, profileId: scope.profileId, profileGeneration: scope.profileGeneration, instanceId: randomUUID().slice(0, 8), directories, isCurrent: valid,
    matchesWorkspace: owner => projectName(owner) === projectName(session) && owner.cwd === session.cwd && JSON.stringify(workspaceDirectories(owner).map(cleanPath)) === JSON.stringify(directories),
    close: () => {
      if (closed) return
      closed = true
      app.off('before-quit', handle.close)
      stopScopeWatch?.()
      for (const socket of sockets) socket.destroy()
      server.close()
      if (process.platform !== 'win32') void unlink(address).catch(() => undefined)
      onClose?.()
    }
  }
  stopScopeWatch = service.observeIdeEvents(name => { if (name === 'server:profiles' && !valid()) handle.close() })
  app.once('before-quit', handle.close)
  return handle
}
