import { describe, expect, it, vi } from 'vitest'
import type { Session } from '../shared/types'
import { app } from 'electron'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { connect } from 'node:net'

vi.mock('electron', () => ({ app: { getPath: vi.fn(), once: vi.fn(), off: vi.fn() } }))

import { ideProjectSessions, ideRouteReferences } from './ide-bridge-server'

it('preserves prompt-revision reply fields and its scoped draft marker through the socket', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'folio-ide-'))
  vi.mocked(app.getPath).mockReturnValue(directory)
  const session: Session = { id: 'revision-chat', title: 'Revision', backend: 'codex', cwd: '/project/chat', folder: 'General' }
  const sendTurn = vi.fn().mockResolvedValue({ session })
  const putScopedPreference = vi.fn().mockResolvedValue(undefined)
  const removeQueued = vi.fn().mockResolvedValue(true)
  const runQueuedNow = vi.fn().mockResolvedValue({ ok: true })
  const moveQueued = vi.fn().mockResolvedValue([])
  const updateQueued = vi.fn().mockResolvedValue(true)
  const skipQueuedCrossChatDelivery = vi.fn().mockResolvedValue(true)
  const scrollTerminal = vi.fn()
  const service = {
    teamHubServerScope: () => ({ profileId: 'test', profileGeneration: 1 }),
    matchesProfileScope: () => true, observeIdeEvents: () => () => {},
    listSessions: async () => [session], ideChatCapabilities: () => ({ targetBackends: ['codex'] }),
    ideRendererContext: () => ({}),
    openTimeline: async () => ({ session, files: [], events: [{
      id: 'legacy-tool', session_id: session.id, run_id: 'legacy-run', type: 'tool_finished',
      output: 'diff --git a/nested/replay.py b/nested/replay.py\n--- a/nested/replay.py\n+++ b/nested/replay.py\n@@ -1 +1 @@\n-old\n+new\n'
    }, {
      id: 'other-tool', session_id: session.id, run_id: 'legacy-run', type: 'tool_finished',
      output: 'diff --git a/other.py b/other.py\n--- a/other.py\n+++ b/other.py\n@@ -1 +1 @@\n-old\n+new\n'
    }, {
      id: 'observed-workspace', session_id: session.id, run_id: 'observed-run', type: 'workspace_changes_observed',
      diff_files: [{ path: 'nested/added.py', additions: 2, deletions: 0, snapshot: true }]
    }] }),
    observedTurnFile: vi.fn(async () => ({ before: '', after: 'added\nsecond\n' })),
    workspaceFile: vi.fn(async () => ({ content: 'new\n', revision: 'current-revision' })),
    absoluteWorkspaceEntries: vi.fn(async (_owner, path) => ({
      entries: path === '/project' || path === session.cwd ? [] : [{ kind: 'file', name: 'clip.MP4' }, { kind: 'directory', name: 'report assets' }],
      has_more: false
    })),
    workspaceSearch: vi.fn(async () => ({
      truncated: true,
      entries: [{ path: 'nested/replay.py', kind: 'file' }, { path: 'nested/replay.py.bak', kind: 'file' }, { path: '/outside/replay.py', kind: 'file' }]
    })),
    ideWorkspaceImageBytes: vi.fn(async () => new Uint8Array([137, 80, 78, 71])),
    ideWorkspaceVideoChunk: vi.fn(async () => ({ data: 'AAAA', total: 3, contentType: 'video/mp4' })),
    openIdeTerminal: vi.fn(() => ({ close() {}, scroll: scrollTerminal })),
    scopedPreference: () => ({ General: { directories: ['/first', '/second', '/project'] } }), sendTurn, putScopedPreference,
    removeQueued, runQueuedNow, moveQueued, updateQueued, skipQueuedCrossChatDelivery
  }
  const { startIdeBridge } = await import('./ide-bridge-server')
  const bridge = await startIdeBridge(service as never, session)
  const socket = connect(bridge.address)
  let serial = 0, input = ''
  const requests = new Map<number, (response: any) => void>()
  socket.on('data', chunk => {
    input += chunk.toString()
    for (let end; (end = input.indexOf('\n')) >= 0;) {
      const response = JSON.parse(input.slice(0, end)); input = input.slice(end + 1)
      requests.get(response.id)?.(response); requests.delete(response.id)
    }
  })
  const request = (op: string, data: object = {}, secret?: string) => new Promise<any>(resolve => {
    const id = ++serial; requests.set(id, resolve); socket.write(JSON.stringify({ id, op, data, secret }) + '\n')
  })
  try {
    expect((await request('hello', {}, bridge.secret)).ok).toBe(true)
    expect((await request('timeline')).ok).toBe(true)
    const legacy = await request('review.preview', { runId: 'legacy-run', path: 'nested/replay.py' })
    expect(legacy.result).toMatchObject([{ path: 'nested/replay.py', before: 'old\n', after: 'new\n', reviewable: false }])
    expect(service.workspaceFile).toHaveBeenCalledExactlyOnceWith(session.id, 'nested/replay.py')
    expect((await request('review.decide', { reviewId: legacy.result[0].id, accept: false })).ok).toBe(false)
    expect((await request('review.preview', { runId: 'unknown-run', path: 'nested/replay.py' })).ok).toBe(false)
    const observed = await request('review.preview', { runId: 'observed-run', path: 'nested/added.py', observed: true })
    expect(observed.result).toMatchObject([{ path: 'nested/added.py', before: '', after: 'added\nsecond\n', reviewable: false }])
    expect(service.observedTurnFile).toHaveBeenCalledExactlyOnceWith(session.id, 'observed-run', 'nested/added.py')
    expect((await request('review.preview', { runId: 'observed-run', path: 'nested/added.py' })).result).toEqual([])
    expect((await request('image', { path: '/second/image.png' })).result.data).toBe('iVBORw==')
    expect(service.ideWorkspaceImageBytes).toHaveBeenCalledWith({ profileId: 'test', profileGeneration: 1 }, session.id, '/second/image.png')
    expect((await request('image', { path: '/outside/image.png' })).ok).toBe(false)
    const chatImage = (path: string) => request('renderer.api', { sessionId: session.id, method: 'workspace.chatImage', args: [path] })
    expect((await chatImage('plots/image.png')).result).toBe('data:image/png;base64,iVBORw==')
    expect(service.ideWorkspaceImageBytes).toHaveBeenLastCalledWith({ profileId: 'test', profileGeneration: 1 }, session.id, 'plots/image.png')
    for (const path of ['../image.png', 'C:/outside.png', '/outside.png', 'plots/secret.txt']) {
      expect((await chatImage(path)).ok).toBe(false)
    }
    expect((await request('file.resolve', { path: '/second/clip.MP4' })).result).toEqual([{ path: '/second/clip.MP4', kind: 'file' }])
    expect((await request('file.resolve', { path: '/second//./report assets/' })).result)
      .toEqual([{ path: '/second/report assets', kind: 'directory' }])
    expect(service.absoluteWorkspaceEntries).toHaveBeenLastCalledWith(session.id, '/second', 0, 500)
    expect((await request('file.resolve', { path: './report assets/' })).result).toEqual([
      { path: '/first/report assets', kind: 'directory' },
      { path: '/second/report assets', kind: 'directory' }
    ])
    expect((await request('file.resolve', { path: 'replay.py' })).result).toEqual([
      { path: '/project/chat/nested/replay.py', kind: 'file', incomplete: true }
    ])
    expect((await request('file.resolve', { path: '../src/clip.MP4' })).result)
      .toEqual([{ path: '/project/src/clip.MP4', kind: 'file' }])
    expect(service.absoluteWorkspaceEntries).toHaveBeenLastCalledWith(session.id, '/project/src', 0, 500)
    service.workspaceSearch.mockClear()
    expect((await request('file.resolve', { path: '../src/replay.py' })).error).toMatch(/not found/)
    expect(service.workspaceSearch).not.toHaveBeenCalled()
    service.absoluteWorkspaceEntries.mockClear()
    expect((await request('file.resolve', { path: '../../project-other/clip.MP4' })).ok).toBe(false)
    expect((await request('file.resolve', { path: '../../../project/clip.MP4' })).ok).toBe(false)
    expect(service.absoluteWorkspaceEntries).not.toHaveBeenCalled()
    expect((await request('file.resolve', { path: 'missing.py' })).ok).toBe(false)
    expect((await request('file.resolve', { path: '/second/../outside/' })).ok).toBe(false)
    expect((await request('file.resolve', { path: '/outside/report assets/' })).ok).toBe(false)
    expect((await request('workspace.video', { path: '/second/clip.MP4', offset: 0 })).result.contentType).toBe('video/mp4')
    expect((await request('workspace.video', { path: '/outside/clip.MP4', offset: 0 })).ok).toBe(false)
    expect((await request('workspace.video', { path: '/second/clip.txt', offset: 0 })).ok).toBe(false)
    expect(service.ideWorkspaceVideoChunk).toHaveBeenCalledExactlyOnceWith({ profileId: 'test', profileGeneration: 1 }, session.id, '/second/clip.MP4', 0)
    expect((await request('entries', { path: '/second/nested' })).ok).toBe(true)
    expect(service.absoluteWorkspaceEntries).toHaveBeenCalledWith(session.id, '/second/nested', 0, 500)
    expect((await request('entries', { path: '/outside' })).ok).toBe(false)
    expect((await request('entries', { path: '/second/../outside' })).ok).toBe(false)
    expect((await request('terminal.open')).ok).toBe(true)
    expect(service.openIdeTerminal.mock.calls[0]?.at(-1)).toBe('/first')
    expect((await request('terminal.scroll', { lines: -40 })).ok).toBe(true)
    expect((await request('terminal.scroll', { lines: 1.5 })).ok).toBe(false)
    expect(scrollTerminal).toHaveBeenCalledExactlyOnceWith(-40)
    expect((await request('renderer.api', { sessionId: session.id, method: 'preference.set', args: ['draft-prompt-revision:' + session.id, 'original'] })).ok).toBe(true)
    expect(putScopedPreference).toHaveBeenCalledWith(expect.anything(), 'draft-prompt-revision:' + session.id, 'original')
    expect((await request('send', { sessionId: session.id, prompt: 'Revised', displayPrompt: '', promptRevisionReply: true, requestId: 'revision-reply' })).ok).toBe(true)
    expect(sendTurn).toHaveBeenCalledWith(expect.objectContaining({ sessionId: session.id, promptRevisionReply: true, displayPrompt: '' }))
    expect((await request('renderer.api', { sessionId: session.id, method: 'preference.set', args: ['draft-prompt-revision:other-chat', 'original'] })).ok).toBe(false)
    const queue = (method: string, args: unknown[], sessionId = session.id) => request('renderer.api', { sessionId, method: 'queue.' + method, args })
    expect((await queue('remove', ['row'], 'foreign-chat')).ok).toBe(false)
    expect(removeQueued).not.toHaveBeenCalled()
    expect((await queue('remove', ['row'])).ok).toBe(true)
    expect((await queue('runNow', ['row'])).ok).toBe(true)
    expect((await queue('move', ['row', 'up', 'neighbor'])).ok).toBe(true)
    expect((await queue('update', ['row', 'Edited', null, null, null, 4])).ok).toBe(true)
    expect((await queue('skipCrossChatDelivery', ['row', { cross_chat_envelope_id: 'envelope' }])).ok).toBe(true)
    expect(removeQueued).toHaveBeenCalledExactlyOnceWith(session.id, 'row')
    expect(runQueuedNow).toHaveBeenCalledExactlyOnceWith(session.id, 'row')
    expect(moveQueued).toHaveBeenCalledExactlyOnceWith(session.id, 'row', 'up', 'neighbor')
    expect(updateQueued).toHaveBeenCalledExactlyOnceWith(session.id, 'row', 'Edited', undefined, undefined, undefined, 4)
    expect(skipQueuedCrossChatDelivery).toHaveBeenCalledExactlyOnceWith(session.id, 'row', { cross_chat_envelope_id: 'envelope' })
  } finally { socket.destroy(); bridge.close(); await rm(directory, { recursive: true, force: true }) }
})

describe('IDE project chat list', () => {
  it('shows only unarchived chats from the opened workspace in recent order', () => {
    const session = (id: string, cwd: string, updated_at: string, archived = false): Session => ({
      id, title: id, backend: 'codex', folder: 'Project', cwd, updated_at, archived
    })
    expect(ideProjectSessions([
      session('older', '/project', '2026-12-01'),
      { ...session('elsewhere', '/project', '2026-12-09'), folder: 'Other' },
      session('archived', '/project', '2026-12-08', true),
      session('newer', '/other', '2026-12-07')
    ], session('opened', '/project', '')).map(item => item.id)).toEqual(['newer', 'older'])
  })
})

it('accepts only an explicit route marker to an active other chat', () => {
  const target: Session = { id: 'peer', title: 'Peer', backend: 'codex', cwd: '/other', updated_at: '2026-12-09' }
  const reference = { session_id: target.id, display_title_snapshot: target.title, source_text_start: 0, source_text_end: 5, action: 'route', grant_intent: true }
  expect(ideRouteReferences([reference], '@Peer please reply', 'source', [target])).toEqual([reference])
  expect(() => ideRouteReferences([{ ...reference, grant_intent: false }], '@Peer please reply', 'source', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Peer please reply', 'peer', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Else please reply', 'source', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Peer please reply', 'source', [{ ...target, archived: true }])).toThrow()
})

it('reverses only a matching recorded text modification and refuses later edits', async () => {
  const { ideReviewBefore } = await import('./ide-bridge-server')
  const diff = '--- a/example.ts\n+++ b/example.ts\n@@ -1,2 +1,2 @@\n const keep = 1\n-old\n+new\n'
  expect(ideReviewBefore(diff, 'example.ts', 'const keep = 1\nnew\n')).toBe('const keep = 1\nold\n')
  expect(() => ideReviewBefore(diff, 'example.ts', 'const keep = 1\nuser edit\n')).toThrow()
  expect(() => ideReviewBefore(diff.replace('--- a/example.ts', '--- /dev/null'), 'example.ts', 'const keep = 1\nnew\n')).toThrow()
})

it('prepares native comparisons for provider-authored structured updates and additions', async () => {
  const { ideReviewPatches } = await import('./ide-bridge-server')
  const patches = ideReviewPatches('*** Update File: /project/alpha.ts\n@@ -1 +1 @@\n-old\n+new\n\n*** Add File: /project/gamma.ts\nexport const gamma = 3\n')
  expect(patches).toHaveLength(2)
  expect(patches[0].hunks[0].lines).toEqual(['-old', '+new'])
  expect(patches[1].oldFileName).toBe('/dev/null')
  expect(patches[1].hunks[0].lines).toEqual(['+export const gamma = 3'])
})

it('preserves trailing blank context through extraction and native patch parsing', async () => {
  const { ideReviewPatches } = await import('./ide-bridge-server')
  const { extractStructuredToolDiff } = await import('../renderer/src/lib/timeline')
  const { applyPatch, reversePatch } = await import('diff')
  const source = extractStructuredToolDiff([{ id: 'blank', seq: 1, ts: '', session_id: 'chat', run_id: 'run', type: 'tool_started', tool: { name: 'apply_patch', input: { changes: [
    { path: '/project/first.ts', kind: 'update', diff: '@@ -1 +1 @@\n-old\n+new\n' },
    { path: '/project/blank.ts', kind: 'update', diff: '@@ -1,2 +1,2 @@\n-old\n+new\n \n' }
  ] } } }])
  const patches = ideReviewPatches(source)
  expect(patches).toHaveLength(2)
  expect(patches[1].hunks[0].lines).toEqual(['-old', '+new', ' '])
  expect(applyPatch('new\n\n', reversePatch(patches[1]))).toBe('old\n\n')
})

it('does not let an unrelated malformed structured patch block the clicked file', async () => {
  const { ideReviewPatches } = await import('./ide-bridge-server')
  const source = '*** Update File: /project/broken.ts\n@@ -1,2 +1,2 @@\n-old\n+new\n\n*** Update File: /project/good.ts\n@@ -1 +1 @@\n-a\n+b\n'
  expect(ideReviewPatches(source, 'good.ts', '/project')).toHaveLength(1)
})

it('keeps an opened IDE socket attached to its own service when the desktop switches profiles', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'folio-ide-profile-'))
  vi.mocked(app.getPath).mockReturnValue(directory)
  const session: Session = { id: 'chat-a', title: 'A', backend: 'codex', cwd: '/project' }
  const scope = { profileId: 'a', profileGeneration: 1, serverIdentity: 'bound-server' }
  const readSyncedSideChat = vi.fn().mockResolvedValue({ session_id: session.id })
  const workspaceEntries = vi.fn().mockResolvedValue({ root: '/project', entries: [], has_more: false })
  let desktopProfile = 'a'
  let observer: ((name: string, payload: object) => void) | undefined
  const ideService = {
    teamHubServerScope: () => scope,
    matchesProfileScope: () => true,
    observeIdeEvents: (listener: (name: string, payload: object) => void) => { observer = listener; return () => { observer = undefined } },
    scopedPreference: () => ({}),
    listSessions: async () => [session],
    ideChatCapabilities: () => ({ targetBackends: ['codex'] }),
    ideRendererContext: () => ({ health: { capabilities: { workspace_files: { relative_paths_only: true } } } }),
    readSyncedSideChat,
    workspaceEntries
  }
  const { startIdeBridge } = await import('./ide-bridge-server')
  const bridge = await startIdeBridge(ideService as never, session)
  const socket = connect(bridge.address)
  let input = ''
  const fileUpdates: unknown[] = []
  const responses = new Map<number, (value: any) => void>()
  socket.on('data', chunk => {
    input += chunk.toString()
    for (let end; (end = input.indexOf('\n')) >= 0;) {
      const packet = JSON.parse(input.slice(0, end)); input = input.slice(end + 1)
      if (packet.event === 'files.changed') fileUpdates.push(packet.data)
      responses.get(packet.id)?.(packet); responses.delete(packet.id)
    }
  })
  let serial = 0
  const request = (op: string, secret?: string, data?: object) => new Promise<any>(resolve => {
    const id = ++serial; responses.set(id, resolve)
    socket.write(JSON.stringify({ id, op, secret, data }) + '\n')
  })
  try {
    expect((await request('hello', bridge.secret)).ok).toBe(true)
    const files = [{ id: 'attachment', session_id: session.id, filename: 'notes.txt' }]
    observer?.('server:files', { ...scope, sessionId: 'another-chat', files: [], total: 0 })
    observer?.('server:files', { ...scope, sessionId: session.id, files, total: 1 })
    expect((await request('context')).result.session.id).toBe('chat-a')
    expect(fileUpdates).toEqual([{ sessionId: session.id, files }])
    desktopProfile = 'b'
    observer?.('server:profiles', {})
    expect(desktopProfile).toBe('b')
    expect((await request('context')).result.session.id).toBe('chat-a')
    expect((await request('entries', undefined, { path: '/project/sub' })).ok).toBe(true)
    expect(workspaceEntries).toHaveBeenCalledExactlyOnceWith('chat-a', 'sub', 0, 500)
    expect((await request('renderer.api', undefined, { method: 'sideChat.read', sessionId: 'foreign' })).ok).toBe(false)
    expect((await request('renderer.api', undefined, { method: 'sideChat.read', sessionId: 'chat-a' })).ok).toBe(true)
    expect(readSyncedSideChat).toHaveBeenCalledExactlyOnceWith(scope, 'chat-a')
    expect(socket.destroyed).toBe(false)
  } finally { socket.destroy(); bridge.close(); await rm(directory, { recursive: true, force: true }) }
})
