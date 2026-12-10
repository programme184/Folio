import React, { useEffect, useMemo, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import rehypeKatex from 'rehype-katex'
import rehypeHighlight from 'rehype-highlight'
import 'katex/dist/katex.min.css'
import { projectTimeline, renderTimelineItems, messageText, isPublicCommentary, isTimelineError } from '@/lib/timeline'
import { normalizeMathDelimiters, stripDecorativeEmojiPrefixes } from '@shared/markdown-math'
import { effectiveFileContentType, isPreviewableFile } from '@shared/file-content-type'
import { timelineEventLabel, timelineStatusLabel } from '@/lib/timeline-labels'
import { chatMentionTrigger, insertChatReference, reconcileChatReferences, validChatReferences } from '@/lib/chat-references'

const vscode = acquireVsCodeApi()
const drafts = new Map()
const mediaRequests = new Map()
let mediaRequestId = 0

function requestMedia(kind, sessionId, fileId, offset = 0) {
  return new Promise((resolve, reject) => {
    const requestId = String(++mediaRequestId)
    const timeout = setTimeout(() => { mediaRequests.delete(requestId); reject(new Error('Media request timed out.')) }, 30000)
    mediaRequests.set(requestId, { sessionId, resolve, reject, timeout })
    vscode.postMessage({ kind, requestId, fileId, offset })
  })
}

function Markdown({ text }) {
  const normalized = useMemo(() => normalizeMathDelimiters(stripDecorativeEmojiPrefixes(text)), [text])
  return <div className="markdown"><ReactMarkdown remarkPlugins={[remarkGfm, remarkMath]} rehypePlugins={[rehypeHighlight, rehypeKatex]} components={{
    a: ({ href, children }) => <a href={/^(https?:|mailto:)/i.test(href || '') ? href : undefined} title={href} onClick={event => {
      event.preventDefault()
      if (/^(https?:|mailto:)/i.test(href || '')) vscode.postMessage({ kind: 'openExternal', url: href })
    }}>{children}</a>,
    code: ({ className, children }) => <code className={className || 'inline-code'}>{children}</code>,
    pre: ({ children }) => <div className="code-block"><pre>{children}</pre></div>
  }}>{normalized}</ReactMarkdown></div>
}

function MediaTile({ file, sessionId }) {
  const type = effectiveFileContentType(file)
  const previewable = isPreviewableFile(file)
  const [source, setSource] = useState('')
  const [error, setError] = useState('')
  const [open, setOpen] = useState(false)
  useEffect(() => {
    if (!previewable) return
    let active = true
    let objectUrl = ''
    ;(async () => {
      try {
        const chunks = []
        let offset = 0
        let total = 0
        do {
          const result = await requestMedia('media.read', sessionId, file.id, offset)
          const binary = atob(result.data)
          const bytes = Uint8Array.from(binary, char => char.charCodeAt(0))
          if (!bytes.length || offset + bytes.length > 100 * 1024 * 1024) throw new Error('Media preview is unavailable.')
          chunks.push(bytes)
          offset += bytes.length
          total = result.total
        } while (offset < total && active)
        if (!active) return
        objectUrl = URL.createObjectURL(new Blob(chunks, { type }))
        setSource(objectUrl)
      } catch (cause) { if (active) setError(String(cause)) }
    })()
    return () => { active = false; if (objectUrl) URL.revokeObjectURL(objectUrl) }
  }, [file.id, previewable, sessionId, type])
  const save = () => { void requestMedia('media.save', sessionId, file.id).catch(cause => setError(String(cause))) }
  return <div className={`media-tile${previewable ? ' has-preview' : ''}`}>
    {previewable && <button type="button" className="media-preview" onClick={() => source && setOpen(true)} aria-label={`Preview ${file.filename}`}>
      {source && type.startsWith('image/') ? <img src={source} alt={file.title || file.filename} loading="lazy" /> : source && type.startsWith('video/') ? <><video src={source} preload="metadata" muted /><span className="play-badge">▶</span></> : <span className="media-placeholder">{error ? 'Preview unavailable' : 'Loading preview…'}</span>}
    </button>}
    <div className="media-meta"><strong title={file.title || file.filename}>{file.title || file.filename}</strong><small>{formatBytes(file.size)}</small><button type="button" onClick={save} title={`Save ${file.filename}`}>↓</button></div>
    {error && <small className="media-error" role="status">{error}</small>}
    {open && <div className="media-dialog-overlay" role="presentation" onClick={() => setOpen(false)} onKeyDown={event => { if (event.key === 'Escape') setOpen(false) }}><div className="media-dialog" role="dialog" aria-modal="true" aria-label={file.title || file.filename} onClick={event => event.stopPropagation()}><header><strong>{file.title || file.filename}</strong><button type="button" autoFocus onClick={() => setOpen(false)} aria-label="Close media preview">×</button></header>{type.startsWith('video/') ? <video src={source} controls autoPlay playsInline /> : <img src={source} alt={file.title || file.filename} />}</div></div>}
  </div>
}

function MediaGrid({ files, sessionId, compact = false }) {
  const [showAll, setShowAll] = useState(false)
  if (!files?.length) return null
  const visible = showAll ? files : files.slice(0, 4)
  return <section className={`media-section${compact ? ' compact' : ''}`}><header>Files &amp; media <small>{files.length}</small></header><div className="media-grid">{visible.map(file => <MediaTile key={file.id} file={file} sessionId={sessionId} />)}</div>{files.length > 4 && <button type="button" className="quiet-button" onClick={() => setShowAll(!showAll)}>{showAll ? 'Show less' : `Show ${files.length - 4} more`}</button>}</section>
}

function Activity({ row }) {
  const events = [...row.events, ...(row.lifecycle || []).map(item => item.event)]
    .filter(event => (['reasoning_summary', 'reasoning_text', 'tool_started', 'tool_finished', 'commentary', 'assistant_commentary', 'code_diff', 'process_started', 'turn_stopped', 'turn_finished'].includes(event.type) || isPublicCommentary(event)) && !event.metadata_only && !event.provider_runtime_context)
    .sort((left, right) => left.seq - right.seq)
  if (!events.length) return null
  return <details className="trace"><summary className="trace-summary"><span>›</span><strong>Working</strong><span className="trace-preview">{events.length} updates</span></summary><ol className="trace-events">{events.map(event => <li key={event.id} className={event.type.startsWith('tool_') ? 'tool' : 'reasoning'}><strong>{event.type.startsWith('tool_') ? event.tool?.name || 'Tool' : isPublicCommentary(event) ? 'Update' : event.type === 'code_diff' ? 'Code changes' : ['process_started', 'turn_stopped', 'turn_finished'].includes(event.type) ? timelineEventLabel(event.type) : 'Thinking'}</strong>{event.type === 'tool_started' ? <pre>{printable(event.tool?.input)}</pre> : <Markdown text={event.text || printable(event.output) || ''} />}</li>)}</ol></details>
}

function SpecialRow({ row, sessionId, routeTargets, onReply, pinnedIds, onPin }) {
  if (row.kind === 'job') return <details className="special-row job"><summary><strong>{row.title || 'Scheduled job'}</strong><span>{timelineStatusLabel(row.latest?.status || row.latest?.type || 'updated')}</span><time>{formatTime(row.latest?.ts)}</time></summary><ol>{row.events.map(event => <li key={event.id}>{timelineEventLabel(event.type)} · {formatTime(event.ts)}</li>)}</ol></details>
  const event = row.event
  const error = isTimelineError(event)
  const imported = row.importedDelivery
  if (row.key?.startsWith('provider-interaction-audit:')) return <details className="special-row"><summary><strong>Provider request history</strong><span>{row.events?.length || 1} updates</span><time>{formatTime(event.ts)}</time></summary><ol>{(row.events || [event]).map(entry => <li key={entry.id}>{timelineEventLabel(entry.type)} · {formatTime(entry.ts)}</li>)}</ol></details>
  const messageStyle = imported || row.crossChatMessage || event.type.startsWith('cross_chat_')
  const title = imported ? `${imported.sender || 'Chat'} · ${imported.kind}` : event.type === 'emergency_alert_raised' ? 'Emergency alert' : messageStyle ? 'Cross-chat message' : event.type.startsWith('team_') ? 'Team message' : timelineEventLabel(event.type)
  const body = imported?.body || messageText(event)
  const sourceId = event.source_session_id
  const targetId = event.target_session_id
  const peerId = sourceId === sessionId ? targetId : sourceId
  const peer = messageStyle && routeTargets.find(item => item.id === peerId)
  const pinned = pinnedIds.has(`message:${event.id}`)
  return <article className={`special-row${error ? ' error' : ''}${messageStyle ? ' cross-chat-message' : ''}${event.type.startsWith('handoff_digest_') ? ' digest' : ''}`}><header><strong>{title}</strong><time>{formatTime(event.ts)}</time><button type="button" className="copy-button pin-control" aria-label={pinned ? 'Unpin item' : 'Pin item'} aria-pressed={pinned} onClick={() => onPin(event.id, title, String(body || ''))}>📌</button></header>{body && body !== title && <Markdown text={String(body)} />}{event.type === 'handoff_digest_received' && event.digest && <details><summary>View digest</summary><Markdown text={event.digest} /></details>}{peer && <button type="button" className="special-action" onClick={() => onReply(peer)}>Reply via Agent to {peer.title}</button>}{row.events?.length > 1 && <small>{row.events.length} updates</small>}</article>
}

function TimelineRow({ row, sessionId, capabilities, routeTargets, pinnedIds, onEdit, onReply, onPin }) {
  if (row.kind === 'message') {
    const primary = row.events[0] || row.event
    const body = row.events.map(messageText).join('\n\n')
    const pinned = pinnedIds.has(`message:${primary.id}`)
    return <div className={`turn-segment ${row.role}`}><div className={`message-row ${row.role}`}><div className="message-surface"><header><span>{row.role === 'user' ? 'You' : 'Agent'}</span><time>{formatTime(row.event.ts)}</time><button type="button" className="copy-button pin-control" aria-label={pinned ? 'Unpin message' : 'Pin message'} aria-pressed={pinned} onClick={() => onPin(primary.id, row.role === 'user' ? 'You' : 'Assistant', body)}>📌</button>{row.role === 'user' && capabilities.promptRevision && <button type="button" className="copy-button" title="Edit prompt" aria-label="Edit prompt" onClick={() => onEdit(row)}>✎</button>}<button type="button" className="copy-button" title="Copy message" aria-label="Copy message" onClick={() => navigator.clipboard.writeText(body)}>⧉</button></header><div className="message-parts">{row.events.map(event => <Markdown key={event.id} text={messageText(event)} />)}</div>{row.role === 'user' && <MediaGrid files={row.files} sessionId={sessionId} compact />}</div></div></div>
  }
  if (row.kind === 'media') return <MediaGrid files={row.files} sessionId={sessionId} />
  if (row.kind === 'progress' || row.kind === 'trace') return <Activity row={row} />
  return <SpecialRow row={row} sessionId={sessionId} routeTargets={capabilities.routeHints ? routeTargets : []} pinnedIds={pinnedIds} onReply={onReply} onPin={onPin} />
}

function printable(value) { return (typeof value === 'string' ? value : value == null ? '' : JSON.stringify(value)).slice(0, 4000) }
function formatBytes(value) { return typeof value === 'number' ? value < 1024 ? `${value} B` : value < 1024 * 1024 ? `${(value / 1024).toFixed(1)} KB` : `${(value / 1024 / 1024).toFixed(1)} MB` : '' }

export function Chat() {
  const [session, setSession] = useState(null)
  const [rawEvents, setRawEvents] = useState([])
  const [files, setFiles] = useState([])
  const [hasMore, setHasMore] = useState(false)
  const [draft, setDraft] = useState('')
  const [references, setReferences] = useState([])
  const [revision, setRevision] = useState(null)
  const [routeTargets, setRouteTargets] = useState([])
  const [capabilities, setCapabilities] = useState({})
  const [pins, setPins] = useState([])
  const [mention, setMention] = useState(null)
  const [sending, setSending] = useState(false)
  const [status, setStatus] = useState('')
  const [connected, setConnected] = useState(true)
  const selected = useRef('')
  const draftRef = useRef('')
  const referencesRef = useRef([])
  const revisionRef = useRef(null)
  const promptRef = useRef(null)
  const preEditDraft = useRef(null)
  const end = useRef(null)
  const timeline = useRef(null)
  const shouldFollow = useRef(true)
  const rows = useMemo(() => renderTimelineItems(projectTimeline(rawEvents, files)), [rawEvents, files])
  const pinnedIds = useMemo(() => new Set(pins.map(pin => pin.id)), [pins])
  const matchingTargets = useMemo(() => mention && capabilities.routeHints
    ? routeTargets.filter(target => target.id !== session?.id && (target.title || target.id).toLocaleLowerCase().includes(mention.query.toLocaleLowerCase()))
    : [], [mention, capabilities.routeHints, routeTargets, session?.id])
  const setCurrentDraft = (value, nextReferences = reconcileChatReferences(draftRef.current, value, referencesRef.current)) => {
    draftRef.current = value; referencesRef.current = nextReferences; setDraft(value); setReferences(nextReferences)
  }
  const setCurrentRevision = value => { revisionRef.current = value; setRevision(value) }

  useEffect(() => {
    const onMessage = ({ data }) => {
      if (data.kind === 'media.response') {
        const pending = mediaRequests.get(data.requestId)
        if (!pending) return
        clearTimeout(pending.timeout)
        mediaRequests.delete(data.requestId)
        if (data.sessionId !== pending.sessionId || data.error) pending.reject(new Error(data.error || 'Chat changed during media load.'))
        else pending.resolve(data.result)
        return
      }
      if (data.kind === 'events') {
        const next = data.session?.id || ''
        if (next !== selected.current) {
          for (const pending of mediaRequests.values()) { clearTimeout(pending.timeout); pending.reject(new Error('Chat changed during media load.')) }
          mediaRequests.clear()
          if (selected.current) drafts.set(selected.current, { text: draftRef.current, references: referencesRef.current, revision: revisionRef.current, preEdit: preEditDraft.current })
          selected.current = next
          const saved = drafts.get(next) || { text: '', references: [], revision: null, preEdit: null }
          setCurrentDraft(saved.text, saved.references)
          setCurrentRevision(saved.revision)
          preEditDraft.current = saved.preEdit
          setMention(null)
          setSending(false)
          shouldFollow.current = true
        }
        setSession(data.session)
        setRawEvents(data.events || [])
        setFiles(data.files || [])
        setRouteTargets(data.routeTargets || [])
        setCapabilities(data.capabilities || {})
        setPins(data.pins || [])
        setHasMore(Boolean(data.hasMore))
      }
      if (data.kind === 'sent' && data.sessionId === selected.current) {
        const restore = revisionRef.current && preEditDraft.current
        setCurrentDraft(restore?.text || '', restore?.references || [])
        preEditDraft.current = null
        setCurrentRevision(null)
        setMention(null)
        drafts.delete(selected.current)
        setSending(false)
        setStatus('')
      }
      if (data.kind === 'error' && (!data.sessionId || data.sessionId === selected.current)) { setStatus(data.error); setSending(false) }
      if (data.kind === 'connection') {
        setConnected(data.connected)
        setStatus(data.connected ? '' : 'Folio disconnected. Reopen this IDE from Folio.')
      }
    }
    window.addEventListener('message', onMessage)
    vscode.postMessage({ kind: 'ready' })
    return () => window.removeEventListener('message', onMessage)
  }, [])

  useEffect(() => { if (shouldFollow.current) end.current?.scrollIntoView({ block: 'end' }) }, [rows])
  const send = () => {
    if (!connected || sending || !draft.trim() || !selected.current) return
    const valid = validChatReferences(draft, references, selected.current)
    if (valid.length !== references.length) { setStatus('A chat reference changed. Select @Chat again.'); return }
    setSending(true)
    vscode.postMessage({ kind: revision ? 'revise' : 'send', prompt: draft, eventId: revision?.eventId, chatReferences: valid })
  }
  const edit = row => {
    const text = row.events.map(messageText).join('\n\n')
    const original = row.events[0] || row.event
    if (!revisionRef.current) preEditDraft.current = { text: draftRef.current, references: referencesRef.current }
    setCurrentDraft(text, validChatReferences(text, row.events.flatMap(event => event.chat_references || []), selected.current))
    setCurrentRevision({ eventId: original.replaces_prompt_event_id?.trim() || original.id })
    setMention(null)
    promptRef.current?.focus()
  }
  const reply = target => {
    const base = revisionRef.current ? preEditDraft.current?.text || '' : draft
    const baseReferences = revisionRef.current ? preEditDraft.current?.references || [] : references
    const inserted = insertChatReference(base, { kind: '@', start: 0, end: 0, query: '' }, target, 'route', { grantIntent: true })
    const next = base.trim() ? inserted.text : `${inserted.text}Please reply to the cross-chat message above.`
    setCurrentDraft(next, [...reconcileChatReferences(base, inserted.text, baseReferences), inserted.reference])
    preEditDraft.current = null
    setCurrentRevision(null)
    setMention(null)
    promptRef.current?.focus()
  }
  const chooseMention = target => {
    if (!mention) return
    const inserted = insertChatReference(draft, mention, target, 'route', { grantIntent: true })
    setCurrentDraft(inserted.text, [...reconcileChatReferences(draft, inserted.text, references), inserted.reference])
    setMention(null)
    promptRef.current?.focus()
    requestAnimationFrame(() => promptRef.current?.setSelectionRange(inserted.caret, inserted.caret))
  }
  const cancelEdit = () => {
    const restore = preEditDraft.current
    setCurrentDraft(restore?.text || '', restore?.references || [])
    preEditDraft.current = null
    setCurrentRevision(null)
    promptRef.current?.focus()
  }
  const pin = (eventId, title, body) => vscode.postMessage({ kind: 'pin.toggle', eventId, title, body })
  return <div className="chat-workspace">
    <header className="chat-header"><strong title={session?.title || ''}>{session?.title || 'Folio Chat'}</strong><button type="button" className="icon-button" onClick={() => vscode.postMessage({ kind: 'refresh' })} title="Refresh chat" aria-label="Refresh chat">↻</button></header>
    <main className="timeline" ref={timeline} onScroll={() => {
      const node = timeline.current
      if (node) shouldFollow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 90
    }}>
      <div className="timeline-content">
        {hasMore && <button type="button" className="older" onClick={() => vscode.postMessage({ kind: 'older' })}>Load older messages</button>}
        {rows.length === 0 && <div className="timeline-empty">Start a conversation in this project</div>}
        {rows.map(row => <TimelineRow key={row.key} row={row} sessionId={session?.id || ''} capabilities={capabilities} routeTargets={routeTargets} pinnedIds={pinnedIds} onEdit={edit} onReply={reply} onPin={pin} />)}
        <div ref={end} className="timeline-end" />
      </div>
    </main>
    <div className="composer-dock"><div className="composer">
      {revision && <div className="revision-banner"><span>Editing message</span><button type="button" onClick={cancelEdit}>Cancel</button></div>}
      <div className="composer-editor"><textarea ref={promptRef} value={draft} onChange={event => {
        const next = event.target.value
        const nextReferences = reconcileChatReferences(draftRef.current, next, referencesRef.current)
        setCurrentDraft(next, nextReferences)
        setMention(capabilities.routeHints ? chatMentionTrigger(next, event.target.selectionStart, nextReferences) : null)
      }} onClick={event => setMention(capabilities.routeHints ? chatMentionTrigger(draft, event.target.selectionStart, references) : null)} onKeyUp={event => { if (event.key.startsWith('Arrow')) setMention(capabilities.routeHints ? chatMentionTrigger(draft, event.target.selectionStart, references) : null) }} onKeyDown={event => {
        if (event.key === 'Escape' && mention) { event.preventDefault(); setMention(null); return }
        if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); if (mention && matchingTargets.length) chooseMention(matchingTargets[0]); else send() }
      }} aria-label="Message Agent" placeholder={revision ? 'Edit message' : 'Message Agent'} disabled={!connected} /></div>
      {mention && matchingTargets.length > 0 && <div className="chat-mention-picker" role="listbox" aria-label="Choose chat">{matchingTargets.slice(0, 8).map(target => <button type="button" role="option" aria-selected="false" key={target.id} onMouseDown={event => event.preventDefault()} onClick={() => chooseMention(target)}><strong>{target.title || target.id}</strong><small>{target.cwd || target.id}</small></button>)}</div>}
      <div className="composer-bar"><button type="button" className="quiet-button" onClick={() => vscode.postMessage({ kind: 'terminal' })} title="Open project terminal">⌘ <span>Terminal</span></button><span className="composer-spacer" />{status && <span className="status" role="status" title={status}>{status}</span>}<button type="button" className="quiet-button" onClick={() => vscode.postMessage({ kind: 'stop' })} title="Stop current run">Stop</button><button type="button" className="send-button" disabled={!connected || sending || !draft.trim()} onClick={send} aria-label={revision ? 'Save edited message' : 'Send message'}>↑</button></div>
    </div></div>
  </div>
}

function formatTime(value) {
  const date = value ? new Date(value) : null
  return date && !Number.isNaN(date.valueOf()) ? date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : ''
}

const root = document.getElementById('root')
if (root) createRoot(root).render(<Chat />)
