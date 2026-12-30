import { app } from 'electron'
import { spawn } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { delimiter, isAbsolute, join } from 'node:path'
import { createConnection } from 'node:net'
import { setTimeout as delay } from 'node:timers/promises'
import type { SettingsStore } from './settings'
import { DEFAULT_SERVER_URL } from '../shared/server-url'
import { appLog } from './logger'

function portFree(): Promise<boolean> {
  return new Promise(resolve => {
    const socket = createConnection(7850, '127.0.0.1')
    const done = (free: boolean) => { socket.destroy(); resolve(free) }
    socket.once('connect', () => done(false))
    socket.once('error', error => done((error as NodeJS.ErrnoException).code === 'ECONNREFUSED'))
    socket.setTimeout(1200, () => done(false))
  })
}

export async function startWindowsServer(settings: SettingsStore): Promise<void> {
  const root = join(process.resourcesPath, 'folio-server')
  const native = existsSync(join(root, 'rust-preview.json'))
  const executable = native ? join(root, 'agentsd.exe') : join(root, 'runtime', 'python.exe')
  if (!existsSync(executable)) return
  const dir = join(app.getPath('userData'), 'local-server')
  const marker = join(dir, 'profile')
  const owned = existsSync(marker) ? readFileSync(marker, 'utf8') : ''
  const profiles = settings.listProfiles()
  const local = profiles.find(p => p.serverUrl === DEFAULT_SERVER_URL)
  // Never adopt an unknown endpoint, replace credentials or revive a removed profile.
  if (owned ? local?.id !== owned : profiles.some(p => p.serverSetupComplete || p.hasAccessToken || p.serverIdentity)) return
  if (!local || !(await portFree())) return
  const token = owned ? settings.accessToken(owned) : randomBytes(32).toString('hex')
  if (!token) throw new Error('Local server credentials unavailable')
  mkdirSync(dir, { recursive: true })
  const stateDir = join(dir, native ? 'rust-preview' : 'state')
  const preview = native
    ? JSON.parse(readFileSync(join(root, 'rust-preview.json'), 'utf8'))
    : undefined
  const codexBin = native ? preview?.codexBin ?? (process.env.PATH ?? '').split(delimiter)
    .filter(folder => isAbsolute(folder))
    .map(folder => join(folder, 'codex.exe')).find(path => existsSync(path)) : null
  if (native && (typeof codexBin !== 'string' || !isAbsolute(codexBin) || !existsSync(codexBin))) {
    throw new Error('Native server preview requires codex.exe on PATH or a configured absolute codexBin')
  }
  const args = native && typeof codexBin === 'string'
    ? ['serve', '--state-dir', stateDir, '--codex-home', join(app.getPath('home'), '.codex'), '--codex-bin', codexBin]
    : ['-X', 'utf8', '-B', join(root, 'server', 'agent_server.py')]
  const child = spawn(executable, [...args, '--bind', '127.0.0.1', '--port', '7850'], {
    cwd: dir, windowsHide: true, stdio: ['pipe', 'ignore', 'ignore'],
    env: { ...process.env, AGENTSDOCK_STATE_DIR: stateDir, AGENTS_SERVER_CONFIG_DIR: join(dir, 'config'),
      ...(native ? { AGENTSDOCK_NATIVE_DESKTOP_PREVIEW: '1', AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND: '1',
        AGENTSDOCK_NATIVE_INBOX_REPLIES: preview?.autoReply === true ? '1' : '0',
        AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW: '1' } : {}),
      AGENTSDOCK_AGENT_TOKEN: token, FOLIO_MANAGED_SERVER: '1' }
  })
  child.stdin.on('error', () => {})
  let failed = false
  child.once('error', () => { failed = true })
  const quit = () => child.stdin.end()
  app.once('before-quit', quit)
  child.once('exit', () => { failed = true; app.removeListener('before-quit', quit) })
  try {
    for (let i = 0; i < 60 && !failed; i++) {
      await delay(200)
      const response = await fetch(DEFAULT_SERVER_URL + '/api/sessions', {
        headers: { Authorization: 'Bearer ' + token }, signal: AbortSignal.timeout(1000), redirect: 'error'
      }).catch(() => null)
      if (!response) continue
      await response.body?.cancel()
      if (!response.ok || failed) break
      if (!owned) {
        settings.updateProfile(local.id, { name: 'Folio · Windows', accessToken: token, serverSetupComplete: true })
        writeFileSync(marker, local.id, { flag: 'wx' })
      }
      appLog('local-server', 'Authenticated Windows server ready')
      return
    }
    throw new Error('Local server did not become ready')
  } catch (error) {
    quit()
    throw error
  }
}
