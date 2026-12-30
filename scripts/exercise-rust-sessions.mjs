// Only called with the disposable listener, fresh state and test token created by check-rust-routes.
import assert from 'node:assert/strict'
import { request } from 'node:http'

export function nativeClient(address, token) {
  const base = 'http://' + address + '/api/'
  return (path, method = 'GET', body, status = 200, extra = {}) => new Promise((resolve, reject) => {
    const req = request(base + path, {
      method, signal: AbortSignal.timeout(5000),
      headers: { 'X-AgentsDock-Token': token, 'Content-Type': 'application/json', ...extra }
    }, res => {
      let data = ''
      res.setEncoding('utf8')
      res.on('data', chunk => { data += chunk })
      res.on('error', reject)
      res.on('end', () => {
        try {
          assert.equal(res.statusCode, status, method + ' ' + path)
          resolve(JSON.parse(data))
        } catch (error) { reject(error) }
      })
    })
    req.on('error', reject)
    req.end(JSON.stringify(body))
  })
}

export async function exerciseSessions(address, token, cwd) {
  const call = nativeClient(address, token)
  const goals = 'admin/codex/goals'
  await call(goals, 'GET', undefined, 403, { 'Sec-Fetch-Mode': 'cors' })
  await call(goals, 'GET', undefined, 401, { 'X-AgentsDock-Token': 'wrong' })
  assert.equal((await call(goals)).enabled, true)
  await call(goals, 'PUT', { enabled: false }, 409)
  assert.equal((await call(goals, 'PUT', { enabled: true })).configurable, false)
  assert.deepEqual((await call('sessions')).sessions, [])
  const create = async () => (await call('sessions', 'POST', { backend: 'codex', cwd })).session.id
  const id = await create()
  const other = await create()
  const path = 'sessions/' + id
  // The Windows file lifecycle test opts into preview separately.
  await call(path + '/workspace', 'GET', undefined, 503)
  const ids = result => result.sessions.map(session => session.id)
  assert.deepEqual(ids(await call(path + '/order', 'POST', { target_id: other, placement: 'after' })), [other, id])
  assert.deepEqual(ids(await call('sessions?summary=true')), [other, id])
  assert.deepEqual(ids(await call(path + '/order', 'POST', { direction: 'up' })), [id, other])
  assert.equal((await call(path + '/unread', 'POST')).session.manual_unread, true)
  await call(path + '/read', 'POST', { last_read_agent_event_seq: -1 }, 422)
  assert.equal((await call(path)).session.manual_unread, true)
  assert.notEqual((await call(path + '/read', 'POST', {})).session.manual_unread, true)
  assert.notEqual((await call(path)).session.manual_unread, true)

  const events = 'ws://' + address + '/api/' + path + '/events?liveness=true'
  async function stream(secret, expected, after = 0) {
    const ws = new WebSocket(events + '&after=' + after, [
      'agentsdock-events-v1', 'agentsdock-token.' + Buffer.from(secret).toString('base64url')
    ])
    const messages = []
    try {
      await new Promise((resolve, reject) => {
        const abort = AbortSignal.timeout(5000)
        abort.onabort = () => reject(new Error('Timed out waiting for ' + expected))
        ws.onerror = () => reject(new Error('WebSocket failed'))
        ws.onclose = e => e.code === 4401 && expected === 'unauthorized' ? resolve() : reject(new Error('Closed ' + e.code))
        ws.onmessage = async e => {
          try {
            assert.equal(ws.protocol, 'agentsdock-events-v1')
            const message = JSON.parse(e.data)
            assert.equal(message.session_id, id)
            messages.push(message)
            if (expected === 'unauthorized') throw new Error('Unauthorized event delivery')
            if (message.type === 'event_stream_status' && message.phase === 'ready') {
              if (expected === 'live') await call(path, 'PATCH', { backend: 'claude' })
              else if (expected === 'ready') resolve()
            } else if (message.type === 'backend_changed' && expected === 'live') resolve()
          } catch (error) { reject(error) }
        }
      })
      return messages
    } finally { ws.close() }
  }
  await stream('wrong', 'unauthorized')
  const live = await stream(token, 'live')
  const seq = live.at(-1).seq
  assert.ok(seq > 0)
  const replay = await stream(token, 'ready')
  assert.equal(replay.filter(e => e.seq === seq && e.type === 'backend_changed').length, 1)
  assert.deepEqual((await stream(token, 'ready', seq)).map(e => e.phase), ['ready'])
}
