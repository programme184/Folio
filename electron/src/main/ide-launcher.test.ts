import childProcess from 'node:child_process'
import { describe, expect, it, vi } from 'vitest'
import { mkdtemp, readFile, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { EventEmitter, once } from 'node:events'
import { connect } from 'node:net'
import { createInterface } from 'node:readline'
import { app } from 'electron'
import { AppService } from './service'
import { ideWorkspaceUri, ideLaunchArguments, ideLinuxSandboxArgs, openSessionIde, prepareIdeProfile } from './ide-launcher'

vi.mock('electron', async () => {
  const { EventEmitter } = await import('node:events')
  return { app: Object.assign(new EventEmitter(), { getAppPath: () => process.cwd(), getPath: vi.fn() }) }
})
vi.mock('./service', () => ({ AppService: vi.fn() }))

describe('Code OSS launcher', () => {
  it('creates hierarchical workspace URIs for server drives and POSIX roots', () => {
    expect(ideWorkspaceUri('D:\\My Project\\a#b')).toBe('folio-remote:/D:/My%20Project/a%23b')
    expect(ideWorkspaceUri('/home/user/project')).toBe('folio-remote:/home/user/project')
  })
  it('passes project and profile paths as separate arguments', () => {
    expect(ideLaunchArguments('/profile data', '/extension data', '/project with spaces')).toEqual([
      '--new-window', '--disable-workspace-trust', '--user-data-dir', '/profile data', '--extensions-dir', '/extension data', '/project with spaces'
    ])
  })

  it('uses the Linux no-sandbox switch only when neither sandbox path works', () => {
    const args = ['--new-window', '/project']
    expect(ideLinuxSandboxArgs(args, 'linux', false, false)).toEqual(['--no-sandbox', ...args])
    expect(ideLinuxSandboxArgs(args, 'linux', true, false)).toEqual(args)
    expect(ideLinuxSandboxArgs(args, 'linux', false, true)).toEqual(args)
    expect(ideLinuxSandboxArgs(args, 'darwin', false, false)).toEqual(args)
  })

  it('seeds independent chat profiles from the last saved IDE theme', async () => {
    const root = await mkdtemp(join(tmpdir(), 'folio-theme-'))
    const preference = join(root, 'color-theme')
    await import('node:fs/promises').then(fs => fs.writeFile(preference, 'Light Modern'))
    const { ideStartupColors } = await import('./ide-launcher')
    const source = join(process.cwd(), 'ide-extension')
    for (const theme of JSON.parse(await readFile(join(source, 'live-markdown/package.json'), 'utf8')).contributes.themes) {
      const startup = await ideStartupColors(source, theme.label)
      expect(startup.theme).toBe(theme.uiTheme)
      expect(startup.themeBackground).toMatch(/^#[a-f0-9]{6,8}$/i)
    }
    for (const id of ['first', 'second']) {
      const profile = join(root, id)
      await prepareIdeProfile(join(process.cwd(), 'ide-extension'), join(profile, 'extensions'), profile, true, preference)
      expect(JSON.parse(await readFile(join(profile, 'User', 'globalStorage', 'storage.json'), 'utf8')))
        .toMatchObject({ theme: 'vs', themeBackground: '#ffffff', windowSplash: { baseTheme: 'vs' } })
      expect(JSON.parse(await readFile(join(profile, 'User', 'settings.json'), 'utf8'))['workbench.colorTheme']).toBe('Light Modern')
    }
  })

  it('installs One Dark Pro and settings for a local-folder IDE without adding a disconnected Folio chat view', async () => {
    const root = await mkdtemp(join(tmpdir(), 'folio-local-theme-'))
    const extensions = join(root, 'extensions')
    const userData = join(root, 'user-data')
    await prepareIdeProfile(join(process.cwd(), 'ide-extension'), extensions, userData, false)
    const settings = JSON.parse(await readFile(join(userData, 'User', 'settings.json'), 'utf8'))
    expect(settings['workbench.colorTheme']).toBe('One Dark Pro')
    expect(settings['workbench.secondarySideBar.defaultVisibility']).toBe('hidden')
    expect((await stat(join(extensions, 'zhuangtongfa.material-theme-3.20.7', 'LICENSE.txt'))).isFile()).toBe(true)
    await expect(stat(join(extensions, 'folio.folio-agent-0.1.0'))).rejects.toMatchObject({ code: 'ENOENT' })
  })
})

it('reopens a chat with the same authenticated socket, and invalidates it on credential changes', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'folio-reopen-'))
  const realSpawn = childProcess.spawn
  const spawn = vi.spyOn(childProcess, 'spawn').mockImplementation(() => realSpawn(process.execPath, ['-e', 'process.exit(0)']))
  const launches = async () => spawn.mock.calls.map(([, args, options]) => ({
    args: args as string[], address: options?.env?.FOLIO_IDE_BRIDGE_ADDRESS, proof: options?.env?.FOLIO_IDE_BRIDGE_SECRET
  }))
  vi.stubEnv('FOLIO_IDE_EXECUTABLE', process.execPath)
  const resourcesPath = Object.getOwnPropertyDescriptor(process, 'resourcesPath')
  Object.defineProperty(process, 'resourcesPath', { configurable: true, value: directory })
  vi.mocked(app.getPath).mockReturnValue(directory)
  const session = { id: 'chat', title: 'Chat', backend: 'codex', cwd: '/project' }
  const scope = { profileId: 'profile', profileGeneration: 1 }
  const events = new EventEmitter()
  let revision = 0
  const service = {
    settings: { connectionRevision: () => revision, getProfile: () => ({ serverIdentity: 'server' }) },
    teamHubServerScope: () => scope, matchesProfileScope: () => true,
    listSessions: async () => [session],
    observeIdeEvents(listener: (name: string) => void) {
      events.on('ide', listener)
      return () => { events.off('ide', listener) }
    }
  }
  const ideService = {
    ...service, start: vi.fn(), stop: vi.fn(), bootstrap: async () => scope, refreshServer: vi.fn(),
    ideRendererContext: () => ({}), ideChatCapabilities: () => ({ targetBackends: ['codex'] }),
    scopedPreference: () => ({}),
    absoluteWorkspaceEntries: async () => ({ entries: [{ name: 'README.md', kind: 'file' }] })
  }
  vi.mocked(AppService).mockImplementation(function () { return ideService as unknown as AppService })
  const desktop = service as unknown as AppService
  let socket: ReturnType<typeof connect> | undefined
  try {
    await expect(openSessionIde(desktop, session.id)).resolves.toBe(true)
    const [first] = await launches()
    const { address, proof } = first
    const connection = connect(address!)
    socket = connection
    const lines = createInterface({ input: connection })[Symbol.asyncIterator]()
    const request = async (id: number, op: string, data?: object, proof?: string) => {
      connection.write(JSON.stringify({ id, op, data, secret: proof }) + '\n')
      const response = await lines.next()
      return response.done ? null : JSON.parse(response.value)
    }
    expect(await request(1, 'hello', undefined, proof)).toMatchObject({ ok: true })

    await expect(Promise.all([openSessionIde(desktop, session.id), openSessionIde(desktop, session.id)]))
      .resolves.toEqual([true, true])
    const repeated = await launches()
    expect(repeated).toHaveLength(2)
    expect(AppService).toHaveBeenCalledTimes(1)
    expect(repeated[1].args).toContain('--reuse-window')
    expect(repeated[1].args.at(-1)).toBe(first.args.at(-1))
    expect(repeated[1].address).toBe(address)
    expect(repeated[1].proof).toBe(proof)
    expect(await request(2, 'entries', { path: '/project' })).toMatchObject({
      ok: true, result: { entries: [{ name: 'README.md' }] }
    })

    const disconnected = once(connection, 'close')
    revision++
    events.emit('ide', 'server:profiles')
    await disconnected
    expect(ideService.stop).toHaveBeenCalledOnce()
    await expect(openSessionIde(desktop, session.id)).resolves.toBe(true)
    expect((await launches())[2].address).not.toBe(address)
  } finally {
    socket?.destroy()
    app.emit('before-quit')
    spawn.mockRestore()
    vi.unstubAllEnvs()
    if (resourcesPath) Object.defineProperty(process, 'resourcesPath', resourcesPath)
    else Reflect.deleteProperty(process, 'resourcesPath')
    await rm(directory, { recursive: true, force: true })
  }
})
