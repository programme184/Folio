import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { useAppStore } from '../store/app-store'
// jsdom has no layout; only the virtualization shell is substituted.
vi.mock('react-virtuoso', async () => {
  const React = await import('react')
  return { Virtuoso: React.forwardRef(function Rows(props: { data: unknown[]; itemContent: (index: number, item: unknown) => React.ReactNode; computeItemKey?: (index: number, item: unknown) => string }, ref) {
    React.useImperativeHandle(ref, () => ({ scrollToIndex: vi.fn() }))
    return <div>{props.data.map((item, index) => <div key={props.computeItemKey?.(index, item) ?? index}>{props.itemContent(index, item)}</div>)}</div>
  }) }
})
const session = { id: 'shared-ide', title: 'Shared IDE', backend: 'codex', cwd: '/project' }
const catalog = { backends: { codex: { models: [{ value: 'first', label: 'First model' }, { value: 'second', label: 'Second model' }], efforts: [] } } }
const postMessage = vi.fn((message: any) => {
  if (message.kind !== 'rpc') return
  let result: any
  if (message.op === 'renderer.api') {
    switch (message.data.method) {
      case 'context': result = { session, profileId: 'ide-test', profileGeneration: 1, locale: 'en', health: { ok: true, capabilities: {} }, runtimeCatalog: catalog }; break
      case 'preference.get': result = message.data.args[1]; break
      case 'runtime': result = catalog; break
      case 'commands': result = { available: false, commands: [] }; break
      case 'timeline.index': result = { landmarks: [], latest_seq: 0, truncated: false }; break
      case 'routes': result = { routes: [], max_routes: null }; break
      case 'queue': result = []; break
      case 'file.stageImage': result = { path: '/managed/clipboard.png', name: 'clipboard.png', size: 4, type: 'image/png' }; break
      case 'file.upload': result = [{ id: 'pasted-image', session_id: session.id, filename: 'clipboard.png', content_type: 'image/png', size: 4 }]; break
      case 'file.preview': result = 'aW1hZ2U='; break
      case 'diff': result = '--- a/src/control.py\n+++ b/src/control.py\n@@ -1 +1 @@\n-old\n+new\n'; break
      default: result = null
    }
  }
  if (message.op === 'pins.list') result = []
  if (message.op === 'workspace.drop') result = [{ path: 'src/main.ts', kind: 'file' }, { path: 'test fixtures', kind: 'directory' }]
  if (message.op === 'send') result = { session }
  queueMicrotask(() => window.dispatchEvent(new MessageEvent('message', { data: { kind: 'rpc.response', requestId: message.requestId, sessionId: message.sessionId, result } })))
})
beforeEach(() => {
  postMessage.mockClear(); vi.stubGlobal('acquireVsCodeApi', () => ({ postMessage }))
  HTMLElement.prototype.scrollIntoView = vi.fn()
  URL.createObjectURL = vi.fn(() => 'blob:shared-image'); URL.revokeObjectURL = vi.fn()
  useAppStore.setState({ sessions: [], snapshots: {}, selectedSessionId: null, health: null, runtimeCatalog: null, profiles: [], activeProfileId: null, drafts: {}, error: null, connected: false })
})
afterEach(() => { cleanup(); vi.unstubAllGlobals() })
async function open(events: any[] = [], files: any[] = []) {
  // @ts-expect-error Production IDE entry is bundled JavaScript.
  const { Chat } = await import('../../../../ide-extension/chat-webview.jsx')
  render(<Chat />)
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session, events, files, routeTargets: [] } }))
  await waitFor(() => expect(useAppStore.getState().runtimeCatalog).toEqual(catalog))
}
it('uses the main Composer draft and shared Markdown file navigation', async () => {
  await open([{ id: 'answer', seq: 1, session_id: session.id, type: 'assistant_text', text: '[Replay](src/replay.py:42:7)' }])
  expect(document.querySelector('.composer')).toBeInTheDocument()
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Keep this draft' } })
  await waitFor(() => expect(useAppStore.getState().drafts[session.id]).toBe('Keep this draft'))
  fireEvent.click(await screen.findByText('Replay'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'file.open', reference: expect.objectContaining({ path: 'src/replay.py', line: 42, column: 7 }) }))
})
it('appends multiple IDE file and directory drops to the mounted composer draft', async () => {
  await open()
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Inspect these' } })
  // Code OSS publishes the full selection internally and only one standard URI.
  // Its webview host may already have prevented the native drop default.
  const prevent = (event: Event) => event.preventDefault()
  document.addEventListener('drop', prevent, { capture: true, once: true })
  fireEvent.drop(editor, { dataTransfer: { types: ['application/vnd.code.uri-list', 'text/uri-list'], files: [], getData: (type: string) => type === 'application/vnd.code.uri-list' ? 'folio-remote:/src/main.ts\r\nfolio-remote:/test%20fixtures' : type === 'text/uri-list' ? 'folio-remote:/src/main.ts' : '' } })
  await waitFor(() => expect(editor).toHaveValue('Inspect these\n\n@src/main.ts @"test fixtures/"\n'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'workspace.drop', data: { uris: ['folio-remote:/src/main.ts', 'folio-remote:/test%20fixtures'] } }))
  expect(editor).toHaveFocus()
})
it('uses the shared composer when Code OSS forwards a drop caught by its iframe shield', async () => {
  await open()
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Existing draft' } })
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'workspace.drop', uris: ['folio-remote:/src/main.ts', 'folio-remote:/test%20fixtures'] } }))
  await waitFor(() => expect(editor).toHaveValue('Existing draft\n\n@src/main.ts @"test fixtures/"\n'))
})
it('renders the main timeline code-change card and opens the shared review viewer', async () => {
  await open([
    { id: 'start', seq: 1, session_id: session.id, run_id: 'run', type: 'turn_started', prompt: 'Fix code', provider_user_authored: true },
    { id: 'diff', seq: 2, session_id: session.id, run_id: 'run', type: 'code_diff', files_changed: 1, additions: 1, deletions: 1, diff_files: [{ path: 'src/control.py', additions: 1, deletions: 1 }] },
    { id: 'finish', seq: 3, session_id: session.id, run_id: 'run', type: 'turn_finished' }
  ])
  const card = await waitFor(() => { const node = document.querySelector('.changes-card'); expect(node).toBeInTheDocument(); return node! })
  fireEvent.click(card)
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'renderer.api', data: { method: 'diff', args: ['run'] } })))
  expect(document.querySelector('.review-panel')).toBeInTheDocument()
  fireEvent.click(await screen.findByTitle('Open in Editor'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'file.open', reference: expect.objectContaining({ path: 'src/control.py' }) }))
})
it('renders shared media tiles and delegates Copy image to the native clipboard', async () => {
  const file = { id: 'image', session_id: session.id, filename: 'figure.png', content_type: 'image/png', size: 5 }
  await open([{ id: 'upload', seq: 1, session_id: session.id, type: 'file_uploaded', file }, { id: 'prompt', seq: 2, session_id: session.id, run_id: 'image-run', type: 'turn_started', prompt: 'See this image', file_ids: ['image'], provider_user_authored: true }, { id: 'finish-image', seq: 3, session_id: session.id, run_id: 'image-run', type: 'turn_finished' }], [file])
  const image = await waitFor(() => { const image = document.querySelector('img[src="blob:shared-image"]'); expect(image).toBeInTheDocument(); return image! })
  fireEvent.contextMenu(image, { clientX: 10, clientY: 10 })
  fireEvent.click(await screen.findByText('Copy Image'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'renderer.api', data: { method: 'file.copyImage', args: ['image'] } }))
})
it('pastes an image through the real shared Composer attachment pipeline', async () => {
  await open()
  const file = new File([new Uint8Array([1, 2, 3, 4])], 'clipboard.png', { type: 'image/png' })
  Object.defineProperty(file, 'arrayBuffer', { value: async () => new Uint8Array([1, 2, 3, 4]).buffer })
  const editor = document.querySelector('.composer textarea')!
  fireEvent.paste(editor, { clipboardData: { files: [file], types: ['Files'], getData: () => '' } })
  await waitFor(() => expect(useAppStore.getState().uploadsBySession[session.id]?.[0]?.id).toBe('pasted-image'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'renderer.api', data: { method: 'file.stageImage', args: ['AQIDBA==', 'clipboard.png', 'image/png'] } }))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'renderer.api', data: { method: 'file.upload', args: [['/managed/clipboard.png']] } }))
  fireEvent.change(editor, { target: { value: 'Describe this image' } })
  await waitFor(() => expect(document.querySelector('.composer .send-button')).not.toBeDisabled())
  fireEvent.click(document.querySelector('.composer .send-button')!)
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'send', data: expect.objectContaining({ fileIds: ['pasted-image'], prompt: 'Describe this image' }) })))
})
it('reuses the main selected-answer follow-up toolbar and preserves the existing draft', async () => {
  await open([{ id: 'follow-up-answer', seq: 1, session_id: session.id, type: 'assistant_text', text: 'Explain the reference trajectory here.' }])
  const passage = await screen.findByText('Explain the reference trajectory here.')
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Existing question' } })
  await waitFor(() => expect(useAppStore.getState().drafts[session.id]).toBe('Existing question'))
  const selection = {
    isCollapsed: false, rangeCount: 1, anchorNode: passage, toString: () => 'reference trajectory',
    getRangeAt: () => ({ getBoundingClientRect: () => ({ left: 12, top: 40, width: 80, height: 16 }) }),
    removeAllRanges: vi.fn()
  } as unknown as Selection
  const selectionSpy = vi.spyOn(window, 'getSelection').mockReturnValue(selection)
  fireEvent(document, new Event('selectionchange'))
  const followUp = await screen.findByRole('button', { name: 'Follow up' })
  fireEvent.mouseDown(followUp)
  fireEvent.click(followUp)
  await waitFor(() => expect(editor).toHaveValue('Existing question\n\n> reference trajectory\n\n'))
  expect(editor).toHaveFocus()
  expect(selection.removeAllRanges).toHaveBeenCalledOnce()
  expect(postMessage.mock.calls.some(([message]) => message.op === 'send')).toBe(false)
  selectionSpy.mockRestore()
})
