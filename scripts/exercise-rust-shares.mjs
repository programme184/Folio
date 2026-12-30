// Runs only against the disposable native listener created by check-rust-routes.
import assert from 'node:assert/strict'
import { appendFile, readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { nativeClient } from './exercise-rust-sessions.mjs'

export async function exerciseShares(address, token, cwd, root) {
  const admin = nativeClient(address, token)
  const base = 'http://' + address
  const { session: { id } } = await admin('sessions', 'POST', { backend: 'codex', cwd })
  assert.match(id, /^[a-zA-Z0-9_-]+$/)
  const journal = join(root, 'sessions', id, 'events.jsonl')
  const initial = await readFile(journal, 'utf8')
  const offset = initial.split('\n').filter(Boolean).length
  // No provider calls. Supply a synthetic journal to the actual projection reader.
  const entries = [
    { type: 'turn_started', prompt: 'visible fixture', run_id: 'visible', client_request_id: 'first' },
    { type: 'turn_finished', run_id: 'visible' },
    { type: 'turn_started', prompt: 'hidden fixture', run_id: 'internal', metadata_only: true, client_request_id: 'second' },
    { type: 'turn_finished', run_id: 'internal', result_text: 'hidden fixture' }
  ]
  await appendFile(journal, entries.map((event, i) =>
    JSON.stringify({ session_id: id, seq: offset + i + 1, id: crypto.randomUUID(), ts: new Date().toISOString(),
      backend: 'claude', transport: 'stream-json', ...event }) + '\n'
  ).join(''))

  const guest = async (path, status, headers = {}, body) => {
    const res = await fetch(base + path, {
      method: body ? 'POST' : 'GET', headers, body: JSON.stringify(body),
      redirect: 'error', signal: AbortSignal.timeout(4000)
    })
    assert.equal(res.status, status)
    return res
  }
  const visible = text => {
    assert.match(text, /visible fixture/)
    assert.doesNotMatch(text, /hidden fixture/)
  }
  const snapshots = 'admin/chat-shares/' + id
  const { digest, through_bytes, messages } = await admin(snapshots + '/preview', 'POST', {})
  visible(JSON.stringify(messages))
  const title = '  Example title  '
  const reviewed = { digest, through_bytes, confirmed_public: true, title }
  const invitations = 'admin/interactive-chat-shares/' + id
  const invitation = { confirmed_interactive: true, title }
  for (const [path, body] of [[snapshots, reviewed], [invitations, invitation]]) {
    for (const invalid of [{ title: '  ' }, { title: 'x'.repeat(257) }, { expires_at: 1 }, { base_url: base + '/invalid' }]) {
      await admin(path, 'POST', { ...body, ...invalid }, 400)
    }
    assert.deepEqual((await admin(path)).shares, [])
  }
  await admin(snapshots, 'POST', { ...reviewed, digest: 'stale' }, 409)
  const snapshot = await admin(snapshots, 'POST', reviewed, 201)
  assert.equal(snapshot.title, title.trim())
  const page = '/share/' + snapshot.access_token + '?page=0'
  visible(await (await guest(page, 200)).text())
  assert.equal((await admin(snapshots + '/' + snapshot.share_id, 'DELETE')).revoked, true)
  await guest(page, 404)

  await admin(invitations, 'POST', {}, 400)
  const share = await admin(invitations, 'POST', invitation, 201)
  assert.equal(share.title, title)
  const state = share.path + '/state'
  await guest(state, 404)
  const redeem = status => guest(share.path + '/redeem', status,
    { origin: base, 'content-type': 'application/json' }, { invitation_token: share.access_token })
  const accepted = await redeem(200)
  const cookie = accepted.headers.get('set-cookie').split(';')[0]
  const data = await (await guest(state, 200, { cookie })).json()
  visible(JSON.stringify(data.messages))
  assert.equal(data.csrf, (await accepted.json()).csrf)
  assert.equal((await admin(invitations + '/' + share.id, 'DELETE')).revoked, true)
  await guest(state, 404, { cookie })
  await redeem(404)
}
