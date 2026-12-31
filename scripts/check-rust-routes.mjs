// Compare the running native listener with the exported FastAPI contract.
// OPTIONS checks registration, not behavior. Never point this at a live server.
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises'
import { request } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { once } from 'node:events'
import { fileURLToPath } from 'node:url'
import { exerciseSessions } from './exercise-rust-sessions.mjs'
import { exerciseShares } from './exercise-rust-shares.mjs'

const server = fileURLToPath(new URL('../server/', import.meta.url))
const contract = JSON.parse(await readFile(join(server, 'rust/crates/contracts/baseline/routes.json'), 'utf8'))
const catalog = new Map()
for (const { methods, path, transport, feature } of contract.routes) {
  // Keep the historical baseline intact while excluding retired update endpoints.
  if (path === '/api/admin/update' || path.startsWith('/api/admin/update/')) continue
  const verbs = transport === 'websocket' ? ['WEBSOCKET'] : methods
  for (const method of verbs) catalog.set(method + ' ' + path, { method, path, feature })
}
const routes = [...catalog.values()]
if (!process.argv[2] || !routes.length) throw Error('Expected a path to a built agentsd and a nonempty route baseline')
const shares = process.argv.includes('--exercise-shares')
if (shares && !process.env.FOLIO_TEST_CODEX) throw Error('Set FOLIO_TEST_CODEX to a Codex executable')
const root = await mkdtemp(join(tmpdir(), 'folio-native-audit-'))
const extra = []
if (shares) {
  await mkdir(join(root, '.codex'))
  extra.push('--codex-bin', resolve(process.env.FOLIO_TEST_CODEX), '--codex-home', join(root, '.codex'))
}
const token = randomUUID()
const proc = spawn(resolve(process.argv[2]), ['serve','--state-dir',root,'--bind','127.0.0.1','--port','0',...extra], {
  windowsHide: true, stdio: ['ignore','pipe','inherit'],
  env: { ...process.env, AGENTSDOCK_AGENT_TOKEN: token, AGENTSDOCK_NATIVE_DESKTOP_PREVIEW: '0',
    USERPROFILE:root, HOME:root, CODEX_HOME:join(root,'.codex'),CODEX_SESSIONS_ROOT:join(root,'.codex','sessions'),
    CLAUDE_PROJECTS_ROOT:join(root,'.claude','projects'),GEMINI_CLI_HOME:root,CURSOR_CONFIG_DIR:join(root,'.cursor'),CURSOR_DATA_DIR:join(root,'.cursor'),
    AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND: shares ? '1' : '0', AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW: '0' }
})
const stopped = once(proc, 'exit')
const lines = createInterface({ input: proc.stdout })
const timeout = setTimeout(() => proc.kill(), 30000)
try {
  const first = await lines[Symbol.asyncIterator]().next()
  if (first.done) throw Error('Rust process exited before listening')
  const { address } = JSON.parse(first.value)
  if (!/^127\.0\.0\.1:\d+$/.test(address)) throw Error('Expected loopback listener')
  // Native-only endpoints reject fetch's Sec-Fetch-Mode, even for OPTIONS.
  const headers = { 'X-AgentsDock-Token': token }
  const probe = path => new Promise((resolve, reject) => {
    const req = request('http://' + address + path, {
      method: 'OPTIONS', headers, signal: AbortSignal.timeout(4000)
    }, res => {
      res.on('error', reject)
      res.on('end', () => resolve(res))
      res.resume()
    })
    req.on('error', reject)
    req.end()
  })
  const health = await fetch('http://' + address + '/api/health', { headers, redirect: 'error', signal: AbortSignal.timeout(4000) })
  const readiness = await health.json()
  const ready = health.ok && readiness.client_api_ready === true && readiness.ok === true
  const missing = []
  const registered = []
  const statuses = {}
  const methodMismatches = []
  for (const {method,path} of routes) {
    const response = await probe(path.replace(/\{[^}]+\}/g,'folio_fixture'))
    const allow = (response.headers.allow || '').split(/\s*,\s*/)
    const status = response.statusCode
    if (![200, 204, 404, 405].includes(status)) throw Error('Unexpected OPTIONS status ' + status + ' for ' + path)
    if (status === 404 || !allow.includes(method === 'WEBSOCKET' ? 'GET' : method)) {
      missing.push(method + ' ' + path)
      if (status !== 404) methodMismatches.push({ method, path, allow })
    } else registered.push(method + ' ' + path)
    statuses[status] = (statuses[status] || 0) + 1
  }
  const absent = new Set(missing)
  const byFeature = {}
  for (const key of missing) {
    const { feature } = catalog.get(key)
    byFeature[feature] = (byFeature[feature] || 0) + 1
  }
  const exercise = process.argv.includes('--exercise')
  if (exercise || shares) {
    const cwd = join(root, 'fixture-project')
    await mkdir(cwd)
    if (exercise) await exerciseSessions(address, token, cwd)
    if (shares) await exerciseShares(address, token, cwd, root)
  }
  console.log(JSON.stringify({
    contractVersion: contract.api_contract_version,
    baseline: routes.length, missingCount: missing.length,
    health: health.status, ready, byFeature, missing, registered, statuses, methodMismatches,
    exercisedSessions: exercise, exercisedShares: shares
  }, null, 2))
  if (!ready || missing.length) process.exitCode = 1
} finally {
  clearTimeout(timeout)
  lines.close()
  proc.kill()
  await stopped
  await rm(root, { recursive:true, force:true })
}
