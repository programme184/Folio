import { expect, it, vi } from 'vitest'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { connect } from 'node:net'
import { app } from 'electron'
import { startIdeBridge } from './ide-bridge-server'

vi.mock('electron', () => ({ app: { getPath: vi.fn(), once: vi.fn(), off: vi.fn() } }))

it('routes language availability through the authenticated socket with the captured project scope', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'folio-navigation-'))
  vi.mocked(app.getPath).mockReturnValue(directory)
  const scope = { profileId: 'navigation', profileGeneration: 3 }
  const workspaceIntelligenceStatus = vi.fn().mockResolvedValue({ root_uri: 'file:///project', languages: [] })
  const service = { scopedPreference: () => ({}),
    teamHubServerScope: () => scope, matchesProfileScope: () => true,
    ideRendererContext: () => ({ health: { capabilities: {} } }),
    observeIdeEvents: () => () => {}, workspaceIntelligenceStatus }
  const bridge = await startIdeBridge(service as never, { id: 'project-chat', title: 'Project', backend: 'codex', cwd: '/project' })
  const socket = connect(bridge.address)
  let input = '', id = 0
  const pending = new Map<number, (value: any) => void>()
  socket.on('data', chunk => {
    input += chunk.toString()
    for (let end; (end = input.indexOf('\n')) >= 0;) {
      const response = JSON.parse(input.slice(0, end)); input = input.slice(end + 1)
      pending.get(response.id)?.(response); pending.delete(response.id)
    }
  })
  const request = (op: string, data = {}, secret?: string) => new Promise<any>(resolve => {
    const serial = ++id; pending.set(serial, resolve)
    socket.write(JSON.stringify({ id: serial, op, data, secret }) + '\n')
  })
  try {
    expect((await request('hello', {}, bridge.secret)).ok).toBe(true)
    expect((await request('intelligence.status')).result.root_uri).toBe('file:///project')
    expect(workspaceIntelligenceStatus).toHaveBeenCalledWith(scope, 'project-chat')
    expect((await request('intelligence.connect', { connectionId: 'test', language: 'shell' })).ok).toBe(false)
  } finally { socket.destroy(); bridge.close(); await rm(directory, { recursive: true, force: true }) }
})
