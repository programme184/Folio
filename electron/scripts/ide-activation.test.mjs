import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import vm from 'node:vm'
import { EventEmitter } from 'node:events'
const require = createRequire(import.meta.url)
const source = readFileSync(new URL('../ide-extension/extension.js', import.meta.url), 'utf8')
const manifest = JSON.parse(readFileSync(new URL('../ide-extension/package.json', import.meta.url)))

test('extension remains eligible in restricted virtual workspaces', () => {
  assert.equal(manifest.capabilities.virtualWorkspaces, true)
  assert.equal(manifest.capabilities.untrustedWorkspaces.supported, 'limited')
})

test('registers remote filesystem before workspace changes and restores both chat views in Restricted Mode', async () => {
  const calls = [], handlers = new Map(), disposables = []
  const noop = () => ({ dispose() {} })
  const context = { session: { id: 'one', cwd: '/project', title: 'One' }, directories: ['/project', '/other'] }
  class Socket extends EventEmitter {
    constructor() { super(); queueMicrotask(() => this.emit('connect')) }
    write(text) {
      const request = JSON.parse(text)
      const result = request.op === 'context' ? context : true
      queueMicrotask(() => this.emit('data', Buffer.from(JSON.stringify({ id: request.id, ok: true, result }) + '\n')))
    }
    destroy() { this.destroyed = true }
  }
  const vscode = {
    EventEmitter: class { event = () => {}; fire() {}; dispose() {} },
    Uri: { from: value => value },
    workspace: {
      isTrusted: false, workspaceFolders: [], requestWorkspaceTrust: async () => { calls.push('trust'); return false },
      registerFileSystemProvider: (scheme, files) => { calls.push('fs'); handlers.set('files', files); return noop() },
      updateWorkspaceFolders: (...args) => { assert.equal(calls[0], 'fs'); calls.push('folders'); assert.equal(args[2].uri.path, '/project'); assert.equal(args[3].uri.path, '/other') },
      registerTextDocumentContentProvider: noop
    },
    window: {
      registerWebviewViewProvider: id => { calls.push(id); return noop() },
      showErrorMessage: error => { throw new Error(error) }, setStatusBarMessage() {},
      createTerminal: () => { throw new Error('Terminal must not start in Restricted Mode') }
    },
    languages: { registerDefinitionProvider: (_selector, provider) => { handlers.set('definitions', provider); return noop() } },
    commands: { registerCommand: (id, handler) => { handlers.set(id, handler); return noop() }, executeCommand: async id => { calls.push(id) } }
  }
  const sandbox = { module: { exports: {} }, Buffer, console, process: { env: { FOLIO_IDE_BRIDGE_ADDRESS: 'test', FOLIO_IDE_BRIDGE_SECRET: 'test' } },
    require: id => id === 'vscode' ? vscode : id === 'node:net' ? { createConnection: () => new Socket() } : id.startsWith('./') ? require('../ide-extension/' + id.slice(2)) : require(id) }
  vm.runInNewContext(source, sandbox)
  await sandbox.module.exports.activate({ subscriptions: disposables, workspaceState: { get: (_key, fallback) => fallback } })
  assert(calls.includes('folio.chats')); assert(calls.includes('folio.chat'))
  assert(calls.includes('workbench.view.extension.folio-chat'))
  for (const command of ['folio.toggleTerminal', 'folio.openTerminal']) await handlers.get(command)()
  const definitions = await handlers.get('definitions').provideDefinition({}, {}, { isCancellationRequested: false })
  assert.equal(definitions.length, 0)
  assert.equal(calls.filter(c => c === 'trust').length, 3)
  for (const item of disposables) item.dispose()
})
