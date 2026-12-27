import { test } from 'node:test'
import assert from 'node:assert/strict'
import { patchFolioIcons, patchFolioTerminalScroll, patchFolioWorkspaceDrop } from './patch-ide-workbench.mjs'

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

test('sends wheel lines to the Folio PTY and preserves application mouse input', async () => {
  const original = 'this._register(this._processManager.onProcessData(a=>this._onProcessData(a))),this._register(i.raw.onData(async a=>{await this._handleOnData(a)}))'
  const patched = patchFolioTerminalScroll(original)
  assert.equal(patchFolioTerminalScroll(patched), patched)
  const install = Function('i', patched)
  const commands = []
  let wheel
  const raw = {
    rows: 30,
    modes: { mouseTrackingMode: 'none' },
    onData() {},
    attachCustomWheelEventHandler(handler) { wheel = handler }
  }
  const host = {
    _register() {},
    _processManager: { onProcessData() {} },
    _commandService: { async executeCommand(...args) { commands.push(args) } },
    shellLaunchConfig: { name: 'Local terminal', customPtyImplementation() {} }
  }
  install.call(host, { raw })
  assert.equal(wheel, undefined)
  host.shellLaunchConfig.name = 'Folio Project Terminal'
  install.call(host, { raw })
  const event = { deltaY: -12, deltaX: 0, deltaMode: 0, preventDefault() {}, stopPropagation() {} }
  assert.equal(wheel(event), false)
  assert.deepEqual(commands, [])
  assert.equal(wheel(event), false)
  assert.equal(wheel({ ...event, deltaMode: 2, deltaY: 3 }), false)
  assert.equal(wheel({ ...event, ctrlKey: true }), true)
  raw.modes.mouseTrackingMode = 'any'
  assert.equal(wheel(event), true)
  assert.deepEqual(commands, [['folio.scrollProjectTerminal', -1], ['folio.scrollProjectTerminal', 80]])
  assert.throws(() => patchFolioTerminalScroll('unknown upstream'), /Unsupported Code OSS/)
})

test('title and empty editor share one tree across color themes', () => {
  const css = '.window-appicon{background-image:url("../../media/code-icon.svg")}' +
    '.letterpress{width:100%;background-image:url("../../media/letterpress-light.svg")}' +
    ['vs-dark', 'hc-light', 'hc-black'].map((theme, i) =>
      `.monaco-workbench.${theme} .letterpress{background-image:url("../../media/letterpress-${['dark','hcLight','hcDark'][i]}.svg")}`).join('') +
    '.other{color:blue}'
  const patched = patchFolioIcons(css)
  assert.equal(patchFolioIcons(patched), patched)
  assert.equal(patched.split('folio-tree.png').length - 1, 2)
  assert.doesNotMatch(patched, /letterpress-|code-icon/)
  assert.match(patched, /width:100%/)
  assert.ok(patched.endsWith('.other{color:blue}'))
  assert.throws(() => patchFolioIcons('.other{}'), /Unsupported IDE icon/)
})
