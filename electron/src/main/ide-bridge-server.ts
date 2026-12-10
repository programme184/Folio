import { app } from 'electron'
import { randomBytes, randomUUID } from 'node:crypto'
import { createServer, type Socket } from 'node:net'
import { chmod, mkdir, unlink } from 'node:fs/promises'
import { join } from 'node:path'
import type { AppService } from './service'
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
    let input = ''
    let terminal: TerminalConnection | null = null
    let currentSession = session
    const knownFiles = new Map<string, AgentFile>()
    const knownEvents = new Map<string, Event>()
    const projectSessions = async (): Promise<Session[]> => ideProjectSessions(await service.listSessions(), session.cwd || '')
    const routeTargets = async (): Promise<Session[]> => {
      const supported = service.ideChatCapabilities().targetBackends
      return (await service.listSessions()).filter(item => !item.archived && supported.includes(item.backend))
    }
    const routeCapabilities = (owner: Session): string[] => [
      ...(owner.backend === 'gemini' ? ['gemini_acp_v1'] : owner.backend === 'opencode' ? [] : ['codex_interactive_v1', 'codex_goal_steer_v1']),
      'cross_chat_handoffs_v1', 'cross_chat_handoffs_v2', 'agent_cross_chat_routes_v2', 'chat_conversation_async_route_v1'
    ]
    const send = (value: unknown): void => { if (!socket.destroyed) socket.write(`${JSON.stringify(value)}\n`) }
    const stopObserving = service.observeIdeEvents((name, payload) => {
      if (!authenticated || !valid()) return
      if (!('profileId' in payload) || payload.profileId !== scope.profileId
        || !('profileGeneration' in payload) || payload.profileGeneration !== scope.profileGeneration) return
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
        send({ event: 'sessions', data: ideProjectSessions(payload.sessions, session.cwd || '') })
        const supported = service.ideChatCapabilities().targetBackends
        send({ event: 'routeTargets', data: payload.sessions.filter(item => !item.archived && supported.includes(item.backend)) })
      }
      if (name === 'server:connection' && 'connected' in payload) send({ event: 'connection', data: payload.connected })
    })
    const cleanup = (): void => { terminal?.close(); terminal = null; stopObserving(); sockets.delete(socket) }
    socket.on('close', cleanup)
    socket.on('error', () => socket.destroy())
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
        case 'context': return { session: currentSession, sessions: await projectSessions(), routeTargets: await routeTargets(), capabilities: service.ideChatCapabilities(), profileId: scope.profileId, profileGeneration: scope.profileGeneration }
        case 'sessions': return projectSessions()
        case 'select': {
          const sessionId = stringArg(data.sessionId, 128)
          const selected = (await projectSessions()).find(item => item.id === sessionId)
          if (!selected || !valid()) throw new Error('This chat is not in the IDE project or the Folio server changed.')
          if (selected.id !== currentSession.id) { terminal?.close(); terminal = null; currentSession = selected; knownFiles.clear(); knownEvents.clear() }
          send({ event: 'session', data: currentSession })
          return currentSession
        }
        case 'entries': return service.workspaceEntries(session.id, pathArg(data.path), Number(data.offset) || 0, 500)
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
          const prompt = stringArg(data.prompt, 200000)
          const references = ideRouteReferences(data.chatReferences, prompt, owner, await routeTargets())
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (references.length && !service.ideChatCapabilities().routeHints) throw new Error('Cross-chat routes are unavailable on this server.')
          return service.sendTurn({ sessionId: owner, prompt, fileIds: [], chatReferences: references,
            clientCapabilities: references.length ? routeCapabilities(currentSession) : undefined,
            clientRequestId: stringArg(data.requestId, 128) })
        }
        case 'revise': {
          const owner = currentSession.id
          if (!service.ideChatCapabilities().promptRevision) throw new Error('Prompt editing is unavailable on this server.')
          const eventId = stringArg(data.eventId, 128)
          const original = knownEvents.get(eventId)
          if (!original || original.session_id !== owner || original.type !== 'turn_started' || original.provider_generated === true) throw new Error('This prompt is unavailable for editing.')
          const prompt = stringArg(data.prompt, 200000)
          const references = ideRouteReferences(data.chatReferences, prompt, owner, await routeTargets())
          if (currentSession.id !== owner) throw new Error('The selected chat changed.')
          if (references.length && !service.ideChatCapabilities().routeHints) throw new Error('Cross-chat routes are unavailable on this server.')
          const fileIds = (original.file_ids ?? []).filter((id): id is string => typeof id === 'string')
          return service.revisePrompt({ sessionId: owner, eventId, prompt, fileIds, chatReferences: references,
            teamReferences: prompt === original.prompt ? original.team_references ?? [] : [],
            clientCapabilities: references.length ? routeCapabilities(currentSession) : [] })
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
      if (input.length > 2500000) { socket.destroy(); return }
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
