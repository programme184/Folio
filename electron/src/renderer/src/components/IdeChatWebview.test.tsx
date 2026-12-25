import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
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
let traceEvents: any[] = []
let confirmAnswer = true
const postMessage = vi.fn((message: any) => {
  if (message.kind !== 'rpc') return
  let result: any
  if (message.op === 'renderer.api') {
    switch (message.data.method) {
      case 'context': result = { session, profileId: 'ide-test', profileGeneration: 1, locale: 'en', health: { ok: true, capabilities: { prompt_revision_v2: { available: true } } }, runtimeCatalog: catalog, syncStatus: 'live' }; break
      case 'preference.get': result = message.data.args[1]; break
      case 'runtime': result = catalog; break
      case 'commands': result = { available: false, commands: [] }; break
      case 'timeline.index': result = { landmarks: [], latest_seq: 0, truncated: false }; break
      case 'routes': result = { routes: [], max_routes: null }; break
      case 'queue': result = []; break
      case 'trace': result = { events: traceEvents.filter(event => event.run_id === message.data.args[0]), has_more: false, next_after: null }; break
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
  if (message.op === 'confirm') result = confirmAnswer
  if (message.op === 'stop') result = { stopped: true, pending: false }
  if (message.op === 'revise') result = { event: { id: 'revision', seq: 10, session_id: session.id, type: 'prompt_revised', prompt: message.data.prompt, replaces_prompt_event_id: message.data.eventId }, replyStarted: true }
  if (message.op === 'media.read') result = { data: message.data.offset ? 'AwQ=' : 'AQI=', total: 4, contentType: message.data.fileId === 'image' ? 'image/png' : 'video/mp4' }
  if (message.op === 'review.summary') result = { complete: true, targets: [{ sessionId: session.id, runId: 'older', files: [{ path: 'earlier.ts', additions: 2, deletions: 0 }] }, { sessionId: session.id, runId: 'run', files: [{ path: 'current.ts', additions: 1, deletions: 1 }] }] }
  queueMicrotask(() => window.dispatchEvent(new MessageEvent('message', { data: { kind: 'rpc.response', requestId: message.requestId, sessionId: message.sessionId, result } })))
})
beforeEach(() => {
  confirmAnswer = true
  postMessage.mockClear(); vi.stubGlobal('acquireVsCodeApi', () => ({ postMessage }))
  HTMLElement.prototype.scrollIntoView = vi.fn()
  URL.createObjectURL = vi.fn((blob: Blob) => `blob:${blob.type}`); URL.revokeObjectURL = vi.fn()
  useAppStore.setState({ sessions: [], snapshots: {}, selectedSessionId: null, health: null, runtimeCatalog: null, profiles: [], activeProfileId: null, drafts: {}, error: null, connected: false, activeSessionIds: new Set(), stoppingSessionIds: new Set(), syncBySession: {}, syncStatus: 'idle' })
})
it('stops a live IDE turn through the shared store without a sandbox modal', async () => {
  const confirm = vi.spyOn(window, 'confirm').mockReturnValue(false)
  await open([{ id: 'running', seq: 1, session_id: session.id, run_id: 'run', type: 'turn_started', prompt: 'Work', provider_user_authored: true }])
  fireEvent.click(await screen.findByRole('button', { name: 'Stop' }))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'stop', sessionId: session.id })))
  expect(postMessage.mock.calls.some(([message]) => message.op === 'confirm')).toBe(false)
  expect(confirm).not.toHaveBeenCalled()
  confirm.mockRestore()
})
it('uses host consent for a syncing IDE turn and honors cancel before stopping', async () => {
  await open([{ id: 'running', seq: 1, session_id: session.id, run_id: 'run', type: 'turn_started', prompt: 'Work', provider_user_authored: true }])
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'renderer.event', name: 'server:sync', payload: { profileId: 'ide-test', profileGeneration: 1, sessionId: session.id, state: 'reconnecting' } } }))
  confirmAnswer = false
  fireEvent.click(await screen.findByRole('button', { name: 'Stop' }))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'confirm' })))
  expect(postMessage.mock.calls.some(([message]) => message.op === 'stop')).toBe(false)
  confirmAnswer = true
  fireEvent.click(screen.getByRole('button', { name: 'Stop' }))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'stop', sessionId: session.id })))
})
it('confirms draft replacement in the host and persists the prompt revision target', async () => {
  await open([{ id: 'original', seq: 1, session_id: session.id, run_id: 'run', type: 'turn_started', prompt: 'Original prompt', provider_user_authored: true }, { id: 'done', seq: 2, session_id: session.id, run_id: 'run', type: 'turn_finished' }])
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Unsaved draft' } })
  confirmAnswer = false
  fireEvent.click(await screen.findByTitle('Edit prompt'))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'confirm' })))
  expect(editor).toHaveValue('Unsaved draft')
  confirmAnswer = true
  fireEvent.click(screen.getByTitle('Edit prompt'))
  await waitFor(() => expect(editor).toHaveValue('Original prompt'))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ data: expect.objectContaining({ method: 'preference.set', args: ['draft-prompt-revision:' + session.id, 'original'] }) })))
  fireEvent.change(editor, { target: { value: 'Revised prompt' } })
  fireEvent.keyDown(editor, { key: 'Enter', code: 'Enter' })
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'revise', data: expect.objectContaining({ eventId: 'original', prompt: 'Revised prompt' }) })))
})
afterEach(() => { cleanup(); vi.unstubAllGlobals() })
async function open(events: any[] = [], files: any[] = [], details = events) {
  traceEvents = details
  // @ts-expect-error Production IDE entry is bundled JavaScript.
  const { Chat } = await import('../../../../ide-extension/chat-webview.jsx')
  render(<Chat />)
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session, events, files, routeTargets: [] } }))
  await waitFor(() => expect(useAppStore.getState().runtimeCatalog).toEqual(catalog))
}
it('removes a promoted queue row when its owning turn starts and ignores stale history', async () => {
  await open()
  const turn = { queued_id: 'queued-send', session_id: session.id, prompt: 'Send this', file_ids: [] }
  const receive = (update: object) => act(() => {
    window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session, ...update } }))
  })
  const queued = { id: 'queued-event', seq: 12, session_id: session.id, type: 'turn_queued', queued_id: turn.queued_id, prompt: turn.prompt }
  const started = { id: 'started-event', seq: 13, session_id: session.id, type: 'turn_started', queued_id: turn.queued_id, run_id: 'next' }
  receive({ events: [queued], queuedTurns: [turn] })
  expect(useAppStore.getState().snapshots[session.id].queuedTurns).toEqual([turn])
  receive({ events: [started], live: true })
  receive({ events: [queued], queuedTurns: [turn] })
  expect(useAppStore.getState().snapshots[session.id].queuedTurns).toEqual([])
})

it('routes queued-message actions through the selected chat bridge', async () => {
  await open()
  await window.agentsDock.queue.remove(session.id, 'queued-one')
  await window.agentsDock.queue.runNow(session.id, 'queued-two')
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ sessionId: session.id, data: { method: 'queue.remove', args: ['queued-one'] } }))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ sessionId: session.id, data: { method: 'queue.runNow', args: ['queued-two'] } }))
  await expect(window.agentsDock.queue.remove('different-chat', 'queued-one')).rejects.toThrow('selected chat changed')
})
it('keeps the history projection stable across metadata and live updates', async () => {
  const event = { id: 'first-answer', seq: 2, session_id: session.id, type: 'assistant_text', text: 'First answer' }
  await open([event])
  const snapshot = () => useAppStore.getState().snapshots[session.id]
  const original = snapshot()
  const receive = (update: object) => act(() => {
    window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: { ...session }, ...update } }))
  })
  receive({ routeTargets: [] })
  receive({ events: [{ ...event }] })
  expect(snapshot()).toBe(original)
  const appended = { ...event, id: 'second-answer', seq: 3, text: 'Second answer' }
  receive({ events: [appended] })
  expect(snapshot().events[0]).toBe(original.events[0])
  expect(snapshot().events).toEqual([event, appended])
  expect(snapshot().generation).toBe(original.generation)
  receive({ events: [{ ...event, id: 'older-answer', seq: 1, text: 'Older answer' }] })
  expect(snapshot().events.map(item => item.seq)).toEqual([1, 2, 3])
  receive({ events: [{ ...event, text: 'Corrected answer' }] })
  expect(await screen.findByText('Corrected answer')).toBeInTheDocument()
  expect(snapshot().timelineListGeneration ?? 0).toBe(original.timelineListGeneration ?? 0)
})
it('uses the main Composer draft and shared Markdown file navigation', async () => {
  await open([{ id: 'answer', seq: 1, session_id: session.id, type: 'assistant_text', text: '[Replay](src/replay.py:42:7)' }])
  expect(document.querySelector('.composer')).toBeInTheDocument()
  const editor = document.querySelector('.composer textarea')!
  fireEvent.change(editor, { target: { value: 'Keep this draft' } })
  await waitFor(() => expect(useAppStore.getState().drafts[session.id]).toBe('Keep this draft'))
  fireEvent.click(await screen.findByText('Replay'))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'file.open', reference: expect.objectContaining({ path: 'src/replay.py', line: 42, column: 7 }) }))
})
it('keeps multiple chat tabs and routes switching and closing without deleting chats', async () => {
  await open()
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'tabs', selectedId: session.id, tabs: [{ id: session.id, title: session.title }, { id: 'another-chat', title: 'Another chat' }] } }))
  fireEvent.click(await screen.findByRole('tab', { name: 'Another chat' }))
  expect(postMessage).toHaveBeenCalledWith({ kind: 'selectChat', sessionId: 'another-chat' })
  fireEvent.click(screen.getByRole('button', { name: 'Close Another chat' }))
  expect(postMessage).toHaveBeenCalledWith({ kind: 'closeChatTab', sessionId: 'another-chat' })
  expect(postMessage.mock.calls.some(([message]) => message.kind === 'delete')).toBe(false)
})
it('persists the mounted composer draft before acknowledging a tab switch', async () => {
  await open()
  fireEvent.change(document.querySelector('.composer textarea')!, { target: { value: 'Unsaved tab draft' } })
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'draft.flush', requestId: 'switch-draft', sessionId: session.id } }))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith({ kind: 'draft.flushed', requestId: 'switch-draft', sessionId: session.id }))
  const write = postMessage.mock.calls.findIndex(([message]) => message.data?.method === 'preference.set' && message.data.args[0] === 'draft:' + session.id && message.data.args[1] === 'Unsaved tab draft')
  const ack = postMessage.mock.calls.findIndex(([message]) => message.kind === 'draft.flushed')
  expect(write).toBeGreaterThanOrEqual(0)
  expect(ack).toBeGreaterThan(write)
})
it('flushes a just-edited draft when focus leaves for a workbench command', async () => {
  await open()
  fireEvent.change(document.querySelector('.composer textarea')!, { target: { value: 'Latest edit before reload' } })
  window.dispatchEvent(new Event('blur'))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ data: expect.objectContaining({ method: 'preference.set', args: ['draft:' + session.id, 'Latest edit before reload'] }) })))
})
it('always recovers completed-turn changes from trace when compact history omits tools', async () => {
  const start = { id: 's', seq: 1, session_id: session.id, run_id: 'compressed', type: 'turn_started', prompt: 'Edit', provider_user_authored: true }
  const end = { id: 'e', seq: 5, session_id: session.id, run_id: 'compressed', type: 'turn_finished' }
  await open([start, { id: 'a', seq: 4, session_id: session.id, run_id: 'compressed', type: 'assistant_text', text: 'Finished the edits.' }, end], [], [start, { id: 'd', seq: 3, session_id: session.id, run_id: 'compressed', type: 'code_diff', diff_files: [{ path: 'recovered.ts', additions: 2, deletions: 1 }] }, end])
  expect(await screen.findByTitle('recovered.ts')).toBeInTheDocument()
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ data: expect.objectContaining({ method: 'trace' }) }))
})
it('shows a recorded-changes status for completed turns with no patch records', async () => {
  await open([{ id: 'n', seq: 12, session_id: session.id, run_id: 'no-patch', type: 'assistant_text', text: 'Answer only.' }, { id: 'nf', seq: 13, session_id: session.id, run_id: 'no-patch', type: 'turn_finished' }])
  expect(await screen.findByText('No recorded file diffs')).toBeInTheDocument()
})
it('distinguishes command activity without a recorded diff from a text-only turn', async () => {
  const answer = { id: 'shell-answer', seq: 25, session_id: session.id, run_id: 'shell-only', type: 'assistant_text', text: 'Moved the modules.' }
  const end = { ...answer, id: 'shell-end', seq: 26, type: 'turn_finished' }
  const tool = { id: 'one-command', name: 'Bash', input: { command: 'python migrate.py' } }
  await open([answer, end], [], [
    { ...answer, id: 'shell-started', seq: 22, type: 'tool_started', tool },
    { ...answer, id: 'shell-finished', seq: 23, type: 'tool_finished', tool, exit_code: 1 },
    { ...answer, id: 'shell-duplicate', seq: 24, type: 'tool_finished', tool, exit_code: 1 },
    end
  ])
  expect(await screen.findByText('1 shell command ran in this turn. The history contains no file diff.')).toBeInTheDocument()
})
it('renders observed cross-repository changes without agent review actions', async () => {
  const answer = { id: 'workspace-answer', seq: 35, session_id: session.id, run_id: 'workspace-change', type: 'assistant_text', text: 'Moved modules.' }
  const end = { ...answer, id: 'workspace-end', seq: 37, type: 'turn_finished' }
  await open([answer, end], [], [{
    ...answer, id: 'workspace-diff', seq: 36, type: 'workspace_changes_observed',
    diff_files: [{ path: 'first/src/entry.py', additions: 2, deletions: 1 }, { path: 'second/src/entry.py', additions: 0, deletions: 1 }]
  }, end])
  const title = await screen.findByText('Workspace changes observed during this turn')
  const footer = title.closest('section')!
  expect(footer).toHaveTextContent('first/src/entry.py')
  expect(footer).toHaveTextContent('second/src/entry.py')
  const links = footer.querySelectorAll('button')
  expect(links).toHaveLength(2)
  expect(links[0]).toHaveTextContent('first/src/entry.py')
  expect(links[1]).toHaveTextContent('second/src/entry.py')
})
it('recovers an idle imported answer even when its finish marker is absent', async () => {
  const answer = { id: 'imported-answer', seq: 20, session_id: session.id, run_id: 'imported', type: 'assistant_text', text: 'Imported final answer.' }
  await open([answer], [], [{ id: 'imported-diff', seq: 19, session_id: session.id, run_id: 'imported', type: 'code_diff', diff_files: [{ path: 'imported.ts', additions: 1, deletions: 0 }] }, answer])
  expect(await screen.findByTitle('imported.ts')).toBeInTheDocument()
})
it('loads video bytes through bounded media ranges and provides a playable source', async () => {
  const file = { id: 'range-video', session_id: session.id, filename: 'clip.mp4', content_type: 'video/mp4', size: 4 }
  await open([{ id: 'video-upload', seq: 1, session_id: session.id, type: 'file_uploaded', file }, { id: 'video-prompt', seq: 2, session_id: session.id, run_id: 'video-run', type: 'turn_started', prompt: 'Watch the clip', file_ids: [file.id], provider_user_authored: true }, { id: 'video-finish', seq: 3, session_id: session.id, run_id: 'video-run', type: 'turn_finished' }], [file])
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ op: 'media.read', data: { fileId: file.id, offset: 2 } })))
  const preview = await screen.findByTitle('Preview')
  fireEvent.click(preview)
  await waitFor(() => expect(document.querySelector('video[controls]')).toHaveAttribute('src', 'blob:video/mp4'))
})
it('loads cumulative history on request and keeps the owning run for each file', async () => {
  await open()
  fireEvent.click(await screen.findByText('Chat changes · View / refresh'))
  fireEvent.click(await screen.findByTitle('earlier.ts'))
  expect(postMessage).toHaveBeenCalledWith({ kind: 'review.open', sessionId: session.id, runId: 'older', path: 'earlier.ts' })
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
it('lists changed files at the end and requests the native editor diff', async () => {
  await open([
    { id: 'start', seq: 1, session_id: session.id, run_id: 'run', type: 'turn_started', prompt: 'Fix code', provider_user_authored: true },
    { id: 'diff', seq: 2, session_id: session.id, run_id: 'run', type: 'code_diff', files_changed: 1, additions: 1, deletions: 1, diff_files: [{ path: 'src/control.py', additions: 1, deletions: 1 }] },
    { id: 'final', seq: 3, session_id: session.id, run_id: 'run', type: 'assistant_text', text: 'Completed the requested edit.' },
    { id: 'finish', seq: 4, session_id: session.id, run_id: 'run', type: 'turn_finished' }
  ])
  expect(document.querySelector('.changes-card')).not.toBeInTheDocument()
  const answer = await screen.findByText('Completed the requested edit.')
  const footer = await screen.findByTitle('src/control.py')
  expect(answer.compareDocumentPosition(footer) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  fireEvent.click(await screen.findByTitle('src/control.py'))
  expect(postMessage).toHaveBeenCalledWith({ kind: 'review.open', sessionId: session.id, runId: 'run', path: 'src/control.py' })
  expect(document.querySelector('.review-panel')).not.toBeInTheDocument()
})
it('renders shared media tiles and delegates Copy image to the native clipboard', async () => {
  const file = { id: 'image', session_id: session.id, filename: 'figure.png', content_type: 'image/png', size: 5 }
  await open([{ id: 'upload', seq: 1, session_id: session.id, type: 'file_uploaded', file }, { id: 'prompt', seq: 2, session_id: session.id, run_id: 'image-run', type: 'turn_started', prompt: 'See this image', file_ids: ['image'], provider_user_authored: true }, { id: 'finish-image', seq: 3, session_id: session.id, run_id: 'image-run', type: 'turn_finished' }], [file])
  const image = await waitFor(() => { const image = document.querySelector('img[src="blob:image/png"]'); expect(image).toBeInTheDocument(); return image! })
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
