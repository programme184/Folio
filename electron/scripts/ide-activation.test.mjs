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
  const fileChanges = []
  const noop = () => ({ dispose() {} })
  const context = { session: { id: 'one', cwd: '/project', title: 'One' }, directories: ['/project', '/other'] }
  let socket
  const requests = []
  let selectTrustAction
  class Socket extends EventEmitter {
    constructor() { super(); socket = this; queueMicrotask(() => this.emit('connect')) }
    write(text) {
      const request = JSON.parse(text)
      requests.push(request.op)
      const result = request.op === 'context' ? context : true
      queueMicrotask(() => this.emit('data', Buffer.from(JSON.stringify({ id: request.id, ok: true, result }) + '\n')))
    }
    destroy() { this.destroyed = true }
  }
  const vscode = {
    EventEmitter: class { event = () => {}; fire(batch) { fileChanges.push(batch) }; dispose() {} },
    FileChangeType: { Changed: 1 },
    Uri: { from: value => value },
    workspace: {
      isTrusted: false, workspaceFolders: [], textDocuments: [],
      registerFileSystemProvider: (scheme, files) => { calls.push('fs'); handlers.set('files', files); return noop() },
      updateWorkspaceFolders: (...args) => { assert.equal(calls[0], 'fs'); calls.push('folders'); assert.equal(args[2].uri.path, '/project'); assert.equal(args[3].uri.path, '/other') },
      registerTextDocumentContentProvider: noop
    },
    window: {
      registerCustomEditorProvider: noop,
      registerWebviewViewProvider: (id, provider) => { calls.push(id); handlers.set(id, provider); return noop() },
      showErrorMessage: error => { throw new Error(error) }, setStatusBarMessage() {},
      showInformationMessage: (_message, action) => {
        calls.push('trust')
        return new Promise(resolve => { selectTrustAction = () => resolve(action) })
      },
      createTerminal: () => { throw new Error('Terminal must not start in Restricted Mode') }
    },
    languages: { registerDefinitionProvider: (_selector, provider) => { handlers.set('definitions', provider); return noop() } },
    commands: { registerCommand: (id, handler) => { handlers.set(id, handler); return noop() }, executeCommand: async id => { calls.push(id) } }
  }
  const sandbox = { module: { exports: {} }, Buffer, console, __dirname: '.', process: { env: { FOLIO_IDE_BRIDGE_ADDRESS: 'test', FOLIO_IDE_BRIDGE_SECRET: 'test' } },
    require: id => {
      if (id === 'vscode') return vscode
      if (id === 'node:net') return { createConnection: () => new Socket() }
      if (id === 'node:fs') return { readFileSync: () => '' }
      return id.startsWith('./') ? require('../ide-extension/' + id.slice(2)) : require(id)
    } }
  vm.runInNewContext(source, sandbox)
  await sandbox.module.exports.activate({ subscriptions: disposables, workspaceState: { get: (_key, fallback) => fallback, update: async () => {} } })
  assert(calls.includes('folio.chats')); assert(calls.includes('folio.chat'))
  assert(calls.includes('workbench.view.extension.folio-chat'))
  for (const command of ['folio.toggleTerminal', 'folio.openTerminal']) await handlers.get(command)()
  const definitions = await handlers.get('definitions').provideDefinition({}, {}, { isCancellationRequested: false })
  assert.equal(definitions.length, 0)
  assert.equal(calls.filter(c => c === 'trust').length, 1)
  assert.equal(requests.some(op => op.startsWith('intelligence.')), false)
  selectTrustAction()
  await new Promise(resolve => setImmediate(resolve))
  assert(calls.includes('workbench.trust.manage'))
  assert.equal(vscode.workspace.isTrusted, false)
  const updates = []
  handlers.get('folio.chat').resolveWebviewView({
    onDidDispose: noop,
    webview: { onDidReceiveMessage: noop, postMessage: message => updates.push(message) }
  })
  const receiveFiles = (sessionId, files) => socket.emit('data', Buffer.from(JSON.stringify({
    event: 'files.changed', data: { sessionId, files }
  }) + '\n'))
  const file = { id: 'attachment', session_id: 'one', filename: 'notes.txt' }
  receiveFiles('other', [{ ...file, id: 'foreign' }])
  receiveFiles('one', [file])
  assert.equal(requests.includes('timeline'), false)
  const timelineUpdates = updates.filter(message => message.kind === 'events')
  assert.equal(timelineUpdates.length, 1)
  assert.deepEqual(JSON.parse(JSON.stringify(timelineUpdates[0].files)), [file])
  vscode.workspace.textDocuments = [
    { uri: { scheme: 'folio-remote', path: '/project/src/guide.md' }, isDirty: false },
    { uri: { scheme: 'folio-remote', path: '/other/clean.py' }, isDirty: false },
    { uri: { scheme: 'folio-remote', path: '/project/src/draft.md' }, isDirty: true },
    { uri: { scheme: 'folio-remote', path: '/project-other/private.md' }, isDirty: false },
    { uri: { scheme: 'file', path: '/project/local.md' }, isDirty: false }
  ]
  for (const type of ['tool_finished', 'turn_finished']) socket.emit('data', Buffer.from(JSON.stringify({
    event: 'timelineEvent', data: { id: type, type, session_id: 'one' }
  }) + '\n'))
  assert.equal(fileChanges.length, 1)
  assert.deepEqual(Array.from(fileChanges[0], change => change.uri.path), [
    '/project', '/other', '/project/src/guide.md', '/other/clean.py'
  ])
  const selection = { start: { line: 4, character: 0 }, end: { line: 6, character: 0 }, isEmpty: false }
  const document = {
    uri: { scheme: 'folio-remote', path: '/project/example.js' },
    isDirty: false,
    getText: () => 'one\ntwo\n'
  }
  vscode.window.activeTextEditor = { document, selection, selections: [selection] }
  vscode.env = { clipboard: { readText: async () => 'one\r\ntwo\r\n' } }
  await handlers.get('folio.copyEditorSelection')()
  assert(calls.includes('editor.action.clipboardCopyAction'))
  assert.deepEqual(JSON.parse(JSON.stringify(updates.at(-1).selection)), {
    path: '/project/example.js', start: 5, end: 6, text: 'one\ntwo\n'
  })
  document.isDirty = true
  await handlers.get('folio.copyEditorSelection')()
  assert.equal(updates.at(-1).selection, null)
  for (const item of disposables) item.dispose()
})
