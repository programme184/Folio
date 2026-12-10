import { workspacePathForAgentFile } from '../renderer/src/lib/workspace-file-links'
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

export interface IdeBridgeHandle {
  address: string
  secret: string
  profileId: string
  profileGeneration: number
  instanceId: string
  reused: boolean
  close(): void
}

const bridges = new Map<string, IdeBridgeHandle>()

/** A Code OSS window keeps one workspace root while its chat selection changes. */
export function ideProjectSessions(sessions: Session[], root: string): Session[] {
  return sessions.filter(item => item.cwd === root && !item.archived)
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

/** A single-session local bridge; no AgentsServer credential enters Code OSS. */
export async function startIdeBridge(service: AppService, session: Session): Promise<IdeBridgeHandle> {
  const scope = service.teamHubServerScope()
  const key = `${scope.profileId}:${session.id}`
  const existing = bridges.get(key)
  if (existing?.profileGeneration === scope.profileGeneration) return { ...existing, reused: true }
  existing?.close()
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
    let authenticated = false
    let fileOwner: number | null = null
    let input = ''
    let terminal: TerminalConnection | null = null
    let currentSession = session
    const knownFiles = new Map<string, AgentFile>()
    const knownEvents = new Map<string, Event>()
    const reviews = new Map<string, { owner: string; path: string; before: string; after: string; revision: string }>()
    const projectSessions = async (): Promise<Session[]> => ideProjectSessions(await service.listSessions(), session.cwd || '')
    const allProjectSessions = async (): Promise<Session[]> => (await service.listSessions()).filter(item => item.cwd === session.cwd)
    const managedSession = async (id: string): Promise<Session> => {
      const item = (await service.listSessions()).find(candidate => candidate.id === id && candidate.cwd === session.cwd)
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
      if (['server:event', 'server:runtime', 'server:provider-runtime', 'server:sessions'].includes(name) && (!('sessionId' in payload) || payload.sessionId === currentSession.id) && (!('event' in payload) || payload.event?.session_id === currentSession.id)) send({ event: 'renderer.event', data: { name, payload } })
      if (name === 'server:runtime' && 'runtimeCatalog' in payload) send({ event: 'composer.runtime', data: { sessionId: currentSession.id, runtime: composerRuntimeChoices(payload.runtimeCatalog, currentSession) } })
      if (name === 'server:event' && 'event' in payload && payload.event?.session_id === currentSession.id) {
        const event = payload.event
        if ('id' in event) knownEvents.set(event.id, event)
        send({ event: 'timelineEvent', data: event })
      }
      if (name === 'server:timeline' && 'sessionId' in payload && payload.sessionId === currentSession.id) send({ event: 'timeline', data: (payload as AppEventMap['server:timeline']).snapshot })
      if (name === 'server:files' && 'sessionId' in payload && payload.sessionId === currentSession.id) send({ event: 'files.changed', data: true })
      if (name === 'server:sessions' && 'sessions' in payload) {
        const current = payload.sessions.find(item => item.id === currentSession.id)
        if (current) { currentSession = current; send({ event: 'session', data: current }) }
        send({ event: 'sessions', data: payload.sessions.filter(item => item.cwd === session.cwd) })
        const supported = service.ideChatCapabilities().targetBackends
        send({ event: 'routeTargets', data: payload.sessions.filter(item => !item.archived && supported.includes(item.backend)) })
      }
      if (name === 'server:connection' && 'connected' in payload) send({ event: 'connection', data: payload.connected })
    })
    const cleanup = (): void => { terminal?.close(); terminal = null; stopObserving(); sockets.delete(socket) }
    socket.on('close', cleanup)
    socket.on('error', () => socket.destroy())
    socket.on('close', () => { if (fileOwner !== null) service.releaseIdeFileOwner(fileOwner) })
    const chatFile = async (fileId: string): Promise<AgentFile> => {
      const owner = currentSession.id
      let file = knownFiles.get(fileId)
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
        case 'context': return { session: currentSession, sessions: await allProjectSessions(), routeTargets: await routeTargets(), capabilities: service.ideChatCapabilities(), renderer: service.ideRendererContext(), profileId: scope.profileId, profileGeneration: scope.profileGeneration }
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
        case 'review.open': {
          const owner = currentSession.id
          const runId = stringArg(data.runId, 128)
          if (![...knownEvents.values()].some(event => event.session_id === owner && event.run_id === runId && event.type === 'code_diff')) throw new Error('This change is not in the selected chat.')
          const diff = await service.codeDiff(owner, runId)
          const result = []
          for (const patch of parsePatch(diff)) {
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
            case 'context': return { ...service.ideRendererContext(), session: currentSession, sessions: await routeTargets(), profileId: scope.profileId, profileGeneration: scope.profileGeneration, draft: service.scopedPreference(scope, 'draft:' + owner, ''), chatReferences: service.scopedPreference(scope, 'draft-chat-references:' + owner, []) }
            case 'preference.get':
            case 'preference.set': {
              const key = stringArg(args[0], 256)
              if (!['draft:', 'draft-chat-references:', 'draft-team-references:', 'prompt-revision:'].some(prefix => key === prefix + owner)) throw new Error('This preference is outside the selected chat.')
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
            case 'workspace.search': return service.workspaceSearch(owner, stringArg(args[0] ?? '', 1024), Math.min(100, Number(args[1]) || 100))
            case 'codex.runtime': return service.codexRuntime(owner)
            case 'claude.runtime': return service.claudeRuntime(owner)
            case 'commands': return service.providerCommands(owner, args[0] === true)
            case 'routes': return service.agentHandoffRoutes(scope, owner)
            case 'queue': return service.queue(owner)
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
            case 'trace': return service.timelineTrace(owner, stringArg(args[0], 128), Number(args[1]), Number(args[2]) || 0, Math.min(500, Number(args[3]) || 100))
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
        case 'entries': return service.workspaceEntries(session.id, pathArg(data.path), Number(data.offset) || 0, 500)
        case 'file.resolve': {
          const owner = currentSession.id
          let path = stringArg(data.path, 4096)
          if (/^(?:\/|[a-z]:[\\/])/i.test(path)) {
            const relative = workspacePathForAgentFile({ source_path: path }, currentSession.cwd)
            if (!relative) throw new Error('This file is outside the IDE workspace.')
            path = relative
          }
          path = pathArg(path).replace(/\\/g, '/')
          if (!path || path.split('/').some(part => part === '..' || part === '.')) throw new Error('Invalid workspace file reference.')
          try {
            await service.workspaceFile(owner, path)
            if (currentSession.id !== owner) throw new Error('The selected chat changed.')
            return [path]
          } catch (error) {
            if (!/not found|does not exist|404|enoent/i.test(error instanceof Error ? error.message : String(error))) throw error
          }
          const page = await service.workspaceSearch(owner, path, 100)
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (page.truncated) throw new Error('The file search is incomplete. Use a full workspace-relative path.')
          const matches = page.entries.filter(entry => entry.kind === 'file' && (entry.path.toLocaleLowerCase() === path.toLocaleLowerCase() || entry.path.toLocaleLowerCase().endsWith('/' + path.toLocaleLowerCase())))
          if (!matches.length) throw new Error('This workspace file was not found.')
          return [...new Set(matches.map(entry => entry.path))]
        }
        case 'file': return service.workspaceFile(session.id, pathArg(data.path))
        case 'write': return service.writeWorkspaceFile(session.id, pathArg(data.path), stringArg(data.content), stringArg(data.revision, 128))
        case 'create': return service.createWorkspaceEntry(session.id, pathArg(data.path), data.kind === 'directory' ? 'directory' : 'file')
        case 'rename': return service.renameWorkspaceEntry(session.id, pathArg(data.path), stringArg(data.name, 255), stringArg(data.revision, 128))
        case 'delete': return service.removeWorkspaceEntry(session.id, pathArg(data.path), stringArg(data.revision, 128), data.recursive === true)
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
          const file = await chatFile(stringArg(data.fileId, 128))
          return service.ideMediaChunk(currentSession.id, file, Number(data.offset))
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
            state => send({ event: 'terminal.state', data: state }))
          return true
        }
        case 'terminal.write': terminal?.write(stringArg(data.text, 65536)); return true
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
  const handle: IdeBridgeHandle = { address, secret, profileId: scope.profileId, profileGeneration: scope.profileGeneration, instanceId: randomUUID().slice(0, 8), reused: false, close: () => {
    if (closed) return
    closed = true
    app.off('before-quit', handle.close)
    stopScopeWatch?.()
    for (const socket of sockets) socket.destroy()
    server.close()
    if (process.platform !== 'win32') void unlink(address).catch(() => undefined)
    if (bridges.get(key) === handle) bridges.delete(key)
  } }
  bridges.set(key, handle)
  stopScopeWatch = service.observeIdeEvents(name => { if (name === 'server:profiles' && !valid()) handle.close() })
  app.once('before-quit', handle.close)
  return handle
}
