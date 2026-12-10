import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'

const postMessage = vi.fn()
beforeEach(() => { postMessage.mockClear(); vi.stubGlobal('acquireVsCodeApi', () => ({ postMessage })) })
afterEach(() => { cleanup(); vi.unstubAllGlobals() })

it('renders IDE history with Folio message hierarchy and Markdown, then restores the chat draft', async () => {
  HTMLElement.prototype.scrollIntoView = vi.fn()
  // @ts-expect-error The Code OSS webview source is bundled as JavaScript.
  const { Chat } = await import('../../../../ide-extension/chat-webview.jsx')
  render(<Chat />)
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: { id: 'one', title: 'First chat' }, events: [
    { id: 'user', seq: 1, session_id: 'one', run_id: 'run', type: 'turn_started', ts: '2026-12-09T12:00:00Z', provider_user_authored: true, prompt: 'Question' },
    { id: 'thinking', seq: 2, session_id: 'one', run_id: 'run', type: 'reasoning_summary', ts: '2026-12-09T12:00:01Z', text: 'Working' },
    { id: 'agent', seq: 3, session_id: 'one', run_id: 'run', type: 'assistant_text', ts: '2026-12-09T12:00:02Z', text: '# Answer\n\n`code` and \\(x^2\\)' },
    { id: 'finished', seq: 4, session_id: 'one', run_id: 'run', type: 'turn_finished', ts: '2026-12-09T12:00:03Z' },
    { id: 'alert', seq: 5, session_id: 'one', type: 'emergency_alert_raised', ts: '2026-12-09T12:00:04Z', message: 'Check this' }
  ], files: [] } }))
  expect(await screen.findByRole('heading', { name: 'Answer' })).toBeInTheDocument()
  expect(screen.getByText('Question').closest('.message-row')).toHaveClass('user')
  expect(screen.getByText('code').tagName).toBe('CODE')
  expect(document.querySelector('.katex')).toBeInTheDocument()
  expect(document.querySelector('.trace')).toBeInTheDocument()
  expect(screen.getByText('Emergency alert')).toBeInTheDocument()
  fireEvent.change(screen.getByRole('textbox', { name: 'Message Agent' }), { target: { value: 'kept draft' } })
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: { id: 'two', title: 'Second chat' }, events: [], files: [] } }))
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Message Agent' })).toHaveValue(''))
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: { id: 'one', title: 'First chat' }, events: [], files: [] } }))
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Message Agent' })).toHaveValue('kept draft'))
  expect(postMessage).toHaveBeenCalledWith({ kind: 'ready' })
})

it('renders an uploaded image and requests its bytes through the chat-scoped bridge', async () => {
  HTMLElement.prototype.scrollIntoView = vi.fn()
  URL.createObjectURL = vi.fn(() => 'blob:test-image')
  URL.revokeObjectURL = vi.fn()
  // @ts-expect-error The Code OSS webview source is bundled as JavaScript.
  const { Chat } = await import('../../../../ide-extension/chat-webview.jsx')
  render(<Chat />)
  const file = { id: 'file-one', session_id: 'media-chat', filename: 'figure.png', size: 68, content_type: 'image/png', event_id: 'uploaded' }
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: { id: 'media-chat', title: 'Media chat' }, events: [
    { id: 'uploaded', seq: 1, session_id: 'media-chat', type: 'file_uploaded', ts: '2026-12-09T12:00:00Z', file },
    { id: 'prompt', seq: 2, session_id: 'media-chat', run_id: 'image-run', type: 'turn_started', ts: '2026-12-09T12:00:01Z', provider_user_authored: true, prompt: 'See image', file_ids: ['file-one'] },
    { id: 'done', seq: 3, session_id: 'media-chat', run_id: 'image-run', type: 'turn_finished', ts: '2026-12-09T12:00:02Z' }
  ], files: [file] } }))
  await waitFor(() => expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'media.read', fileId: 'file-one', offset: 0 })))
  const request = postMessage.mock.calls.find(([message]) => message.kind === 'media.read')?.[0]
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'media.response', requestId: request.requestId, sessionId: 'media-chat', result: { data: 'iVBORw0KGgo=', total: 8, contentType: 'image/png' } } }))
  await waitFor(() => expect(screen.getByAltText('figure.png')).toHaveAttribute('src', 'blob:test-image'))
})

it('edits a prompt and sends a selected cross-chat route from the IDE composer', async () => {
  HTMLElement.prototype.scrollIntoView = vi.fn()
  // @ts-expect-error The Code OSS webview source is bundled as JavaScript.
  const { Chat } = await import('../../../../ide-extension/chat-webview.jsx')
  render(<Chat />)
  const first = { id: 'first', title: 'First', backend: 'codex' }
  const second = { id: 'second', title: 'Second', backend: 'codex' }
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'events', session: first, routeTargets: [first, second], capabilities: { promptRevision: true, routeHints: true }, events: [
    { id: 'prompt-one', seq: 1, session_id: 'first', run_id: 'run', type: 'turn_started', ts: '2026-12-09T12:00:00Z', provider_user_authored: true, prompt: 'Original' },
    { id: 'done', seq: 2, session_id: 'first', run_id: 'run', type: 'turn_finished', ts: '2026-12-09T12:00:01Z' }
  ], files: [] } }))
  fireEvent.change(screen.getByRole('textbox', { name: 'Message Agent' }), { target: { value: 'saved draft' } })
  fireEvent.click(screen.getByRole('button', { name: 'Pin message' }))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'pin.toggle', eventId: 'prompt-one', title: 'You', body: 'Original' }))
  fireEvent.click(await screen.findByRole('button', { name: 'Edit prompt' }))
  const editor = screen.getByRole('textbox', { name: 'Message Agent' })
  expect(editor).toHaveValue('Original')
  fireEvent.change(editor, { target: { value: 'Revised' } })
  fireEvent.click(screen.getByRole('button', { name: 'Save edited message' }))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'revise', eventId: 'prompt-one', prompt: 'Revised', chatReferences: [] }))
  window.dispatchEvent(new MessageEvent('message', { data: { kind: 'sent', sessionId: 'first' } }))
  await waitFor(() => expect(editor).toHaveValue('saved draft'))
  fireEvent.change(editor, { target: { value: '@Sec' }, selectionStart: 4 })
  fireEvent.click(await screen.findByRole('option', { name: /Second/ }))
  expect(editor).toHaveValue('@Second ')
  fireEvent.change(editor, { target: { value: '@Second Please reply to this chat.' } })
  fireEvent.click(screen.getByRole('button', { name: 'Send message' }))
  expect(postMessage).toHaveBeenCalledWith(expect.objectContaining({ kind: 'send', prompt: '@Second Please reply to this chat.', chatReferences: [expect.objectContaining({ session_id: 'second', action: 'route', grant_intent: true, source_text_start: 0, source_text_end: 7 })] }))
})
