// Compare the running native listener with the exported FastAPI contract.
// OPTIONS checks registration, not behavior. Never point this at a live server.
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { once } from 'node:events'
import { fileURLToPath } from 'node:url'

const server = fileURLToPath(new URL('../server/', import.meta.url))
const python = await readFile(join(server, 'agent_server.py'), 'utf8')
const literal = [...python.matchAll(/^@app\.(get|post|put|patch|delete|head|websocket)\(\s*["'](\/api\/[^"']+)["']/gm)]
  .map(([, verb, path]) => ({ method: verb.toUpperCase(), path }))
const contract = JSON.parse(await readFile(join(server, 'rust/crates/contracts/baseline/routes.json'), 'utf8'))
const catalog = new Map()
for (const { methods, path, transport, feature } of contract.routes) {
  const verbs = transport === 'websocket' ? ['WEBSOCKET'] : methods
  for (const method of verbs) catalog.set(method + ' ' + path, { method, path, feature })
}
const routes = [...catalog.values()]
if (!process.argv[2] || !routes.length) throw Error('Expected a path to a built agentsd and a nonempty route baseline')
const root = await mkdtemp(join(tmpdir(), 'folio-native-audit-'))
const token = randomUUID()
const proc = spawn(resolve(process.argv[2]), ['serve','--state-dir',root,'--bind','127.0.0.1','--port','0'], {
  windowsHide: true, stdio: ['ignore','pipe','inherit'],
  env: { ...process.env, AGENTSDOCK_AGENT_TOKEN: token, AGENTSDOCK_NATIVE_DESKTOP_PREVIEW: '0', AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND: '0' }
})
const stopped = once(proc, 'exit')
const lines = createInterface({ input: proc.stdout })
const timeout = setTimeout(() => proc.kill(), 30000)
try {
  const first = await lines[Symbol.asyncIterator]().next()
  if (first.done) throw Error('Rust process exited before listening')
  const { address } = JSON.parse(first.value)
  if (!/^127\.0\.0\.1:\d+$/.test(address)) throw Error('Expected loopback listener')
  const headers = { authorization: 'Bearer ' + token }
  const call = (path, method) => fetch('http://' + address + path, { method, headers, redirect:'error', signal:AbortSignal.timeout(4000) })
  const health = await call('/api/health', 'GET')
  const readiness = await health.json()
  const ready = health.ok && readiness.client_api_ready === true && readiness.ok === true
  const missing = []
  for (const {method,path} of routes) {
    const response = await call(path.replace(/\{[^}]+\}/g,'folio_fixture'), 'OPTIONS')
    const allow = (response.headers.get('allow') || '').split(/\s*,\s*/)
    await response.body?.cancel()
    if (response.status === 404 || !allow.includes(method === 'WEBSOCKET' ? 'GET' : method)) missing.push(method + ' ' + path)
  }
  const absent = new Set(missing)
  const literalMissing = literal.filter(({method,path}) => {
    const key = method + ' ' + path
    return !catalog.has(key) || absent.has(key)
  }).length
  const byFeature = {}
  for (const key of missing) {
    const { feature } = catalog.get(key)
    byFeature[feature] = (byFeature[feature] || 0) + 1
  }
  console.log(JSON.stringify({
    contractVersion: contract.api_contract_version,
    baseline: routes.length, missingCount: missing.length,
    literalCount: literal.length, literalMissing,
    health: health.status, ready, byFeature, missing
  }, null, 2))
  if (!ready || missing.length) process.exitCode = 1
} finally {
  clearTimeout(timeout)
  lines.close()
  proc.kill()
  await stopped
  await rm(root, { recursive:true, force:true })
}
