import { test } from 'node:test'
import assert from 'node:assert/strict'
import { patchFolioWorkspaceDrop } from './patch-ide-workbench.mjs'

test('forwards real host drop data only for Folio Chat and disposes listeners', () => {
  const original = '_startBlockingIframeDragEvents(){this.element&&(this.element.style.pointerEvents="none")}'
  const patched = patchFolioWorkspaceDrop(original)
  assert.equal(patchFolioWorkspaceDrop(patched), patched)
  const methods = Function(`return ({${patched}})`)()
  for (const view of ['folio.chat', 'folio.chats', 'other.extension']) {
    const listeners = new Map(), messages = [], disposables = []
    const target = { addEventListener: (name, fn) => listeners.set(name, fn), removeEventListener: name => listeners.delete(name) }
    const host = { ...methods, providedViewType: view, element: { parentElement: target, style: {} }, _register: d => disposables.push(d), _send: (...args) => messages.push(args) }
    host._startBlockingIframeDragEvents()
    host._startBlockingIframeDragEvents()
    assert.equal(host.element.style.pointerEvents, 'none')
    if (view !== 'folio.chat') { assert.equal(listeners.size, 0); continue }
    assert.equal(disposables.length, 1)
    let prevented = 0
    const event = { preventDefault: () => prevented++, stopPropagation() {}, dataTransfer: { types: ['application/vnd.code.uri-list'], getData: type => type === 'application/vnd.code.uri-list' ? 'folio-remote:/alpha.ts\r\nfolio-remote:/test%20fixtures' : '' } }
    listeners.get('dragover')(event)
    listeners.get('drop')(event)
    assert.equal(prevented, 2)
    assert.deepEqual(messages, [['message', { message: { kind: 'workspace.drop', uris: ['folio-remote:/alpha.ts', 'folio-remote:/test%20fixtures'] }, transfer: [] }]])
    disposables[0].dispose()
    assert.equal(listeners.size, 0)
  }
  assert.throws(() => patchFolioWorkspaceDrop('unknown upstream'), /Unsupported Code OSS/)
})
