import { test } from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import nav from '../ide-extension/code-navigation.js'

test('maps only project file URIs, decoding file names once', () => {
  assert.equal(nav.remotePath('file:///project', 'file:///project/src/a%20b.py'), 'src/a b.py')
  for (const uri of ['file:///project-other/a.py', 'file:///outside/a.py', 'file://other/project/a.py', 'file:///project/a%2fb.py', 'file:///project/a.py?x', 'https://example.org/project/a.py']) assert.equal(nav.remotePath('file:///project', uri), null)
})

class Bridge extends EventEmitter {
  calls = []
  async request(op, data) {
    this.calls.push({ op, data })
    if (op === 'intelligence.status') return { root_uri: 'file:///project', languages: [{ id: 'python', available: true }] }
    if (op === 'intelligence.send') {
      const packet = JSON.parse(data.message)
      if (packet.id) queueMicrotask(() => this.emit('intelligence', { connectionId: data.connectionId, type: 'message', message: JSON.stringify({ id: packet.id, result: packet.method === 'initialize' ? { capabilities: {} } : [{ uri: 'file:///project/target.py', range: { start: { line: 2, character: 0 }, end: { line: 2, character: 3 } } }] }) }))
    }
  }
}
const document = { uri: { path: '/src/a b.py' }, languageId: 'python', version: 2, getText: () => 'unsaved()' }
const token = { isCancellationRequested: false, onCancellationRequested: () => ({ dispose() {} }) }

test('initializes once, snapshots unsaved buffers, closes documents and releases connection', async () => {
  const bridge = new Bridge(), client = new nav.NavigationClient(bridge, 'python')
  try {
    const [a, b] = await Promise.all([client.definition(document, { line: 0, character: 2 }, token), client.definition(document, { line: 0, character: 2 }, token)])
    assert.equal(a[0].uri, 'file:///project/target.py'); assert.deepEqual(a, b)
    const packets = bridge.calls.filter(c => c.op === 'intelligence.send').map(c => JSON.parse(c.data.message))
    assert.equal(packets.filter(p => p.method === 'initialize').length, 1)
    assert.deepEqual(packets.filter(p => p.method.startsWith('textDocument/')).map(p => p.method), ['textDocument/didOpen', 'textDocument/definition', 'textDocument/didClose', 'textDocument/didOpen', 'textDocument/definition', 'textDocument/didClose'])
    assert.equal(packets.find(p => p.method === 'textDocument/didOpen').params.textDocument.text, 'unsaved()')
    assert.equal(packets.find(p => p.method === 'textDocument/didOpen').params.textDocument.uri, 'file:///project/src/a%20b.py')
  } finally { client.dispose() }
  assert.equal(bridge.listenerCount('intelligence'), 0)
  assert.equal(bridge.calls.at(-1).op, 'intelligence.disconnect')
})

test('missing language service surfaces setup guidance before opening a socket', async () => {
  const bridge = new Bridge()
  bridge.request = async op => { if (op === 'intelligence.status') return { languages: [{ id: 'python', available: false, install_hint: 'Install pyright on the server' }] } }
  const client = new nav.NavigationClient(bridge, 'python')
  await assert.rejects(client.ready, /Install pyright on the server/)
  client.dispose()
})

// Multi-root workspaces expose absolute server paths rather than legacy /src paths.
test('absolute project document paths are not prefixed twice', async () => {
  const bridge = new Bridge(), client = new nav.NavigationClient(bridge, 'python')
  try {
    await client.definition({ ...document, uri: { path: '/project/src/a b.py' } }, { line: 0, character: 0 }, token)
    const packets = bridge.calls.filter(c => c.op === 'intelligence.send').map(c => JSON.parse(c.data.message))
    assert.equal(packets.find(p => p.method === 'textDocument/didOpen').params.textDocument.uri, 'file:///project/src/a%20b.py')
  } finally { client.dispose() }
})

test('Windows language server drive casing still enforces project boundaries', () => {
  assert.equal(nav.remotePath('file:///D:/Repo', 'file:///d%3A/Repo/a.ts'), 'a.ts')
  assert.equal(nav.remotePath('file:///D:/Repo', 'file:///e%3A/Repo/a.ts'), null)
})
