import { FullChatMessagesContext } from '@/components/TimelineRows'
import React, { useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { TooltipProvider } from '@radix-ui/react-tooltip'
import { Composer } from '@/components/Composer'
import { AnswerFollowUp } from '@/components/AnswerFollowUp'
import { Timeline } from '@/components/Timeline'
import { SideChatPopover } from '@/components/SideChatPopover'
import { SideChatController } from '@/lib/side-chat'
import { ChatChangesSummary, CodeChangesAtEndContext } from '@/components/CodeChangesList'
import { CodexRuntimeProvider } from '@/components/CodexRuntimeContext'
import { ClaudeRuntimeProvider } from '@/components/ClaudeRuntimeContext'
import { useAppStore, mergeSnapshots, pendingTurnSubmissionAccepted, updateActiveSessions, flushActiveWorkspace, invalidateQueuedTurnsRequests } from '@/store/app-store'
import { setLocale, t } from '@shared/i18n'
import { updateQueuedTurns } from '@shared/queue'
import { nativeFileRefsFromFiles } from '@/lib/native-files'
import { appendComposerDraft } from '@/lib/composer-draft-append'
import { captureWorkspaceScope } from '@/lib/workspace-preferences'
import { workspaceMentionText, hasWorkspaceDragData } from '@/lib/workspace-file-mentions'
import { createIdeRendererBridge } from './renderer-bridge'
import '@/styles.css'
import 'highlight.js/styles/github-dark.css'
import 'katex/dist/katex.min.css'

// VS Code updates the webview body on both initial display and live theme changes.
function syncWorkbenchTheme() {
  const light = document.body.classList.contains('vscode-light') ||
    document.body.classList.contains('vscode-high-contrast-light')
  document.documentElement.dataset.theme = light ? 'light' : 'dark'
}
syncWorkbenchTheme()
new MutationObserver(syncWorkbenchTheme).observe(document.body, { attributes: true, attributeFilter: ['class'] })

const vscode = acquireVsCodeApi()
const bridge = createIdeRendererBridge(vscode)
window.agentsDock = bridge.api
const report = error => useAppStore.getState().setError(error instanceof Error ? error.message : String(error))

function hydrate(data) {
  const session = data.session
  bridge.select(session.id)
  useAppStore.setState(previous => {
    const before = previous.snapshots[session.id]
    const events = data.events?.slice().sort((left, right) => left.seq - right.seq) ?? []
    const files = data.files ?? []
    let queuedTurns = before?.queuedTurns ?? []
    if (Array.isArray(data.queuedTurns)) {
      // The queue belongs to the server snapshot. Retain later events that
      // arrived over the live stream while the snapshot was in flight.
      const through = events.at(-1)?.seq ?? 0
      queuedTurns = (before?.events ?? []).filter(event => event.seq > through).reduce(updateQueuedTurns, data.queuedTurns)
    } else if (data.live) {
      const through = before?.events.at(-1)?.seq ?? 0
      queuedTurns = events.filter(event => event.seq > through).reduce(updateQueuedTurns, queuedTurns)
    }
    const snapshot = mergeSnapshots(before, {
      ...before,
      session,
      events,
      files,
      queuedTurns,
      filesTotal: Math.max(before?.filesTotal ?? 0, files.length),
      hasMoreEvents: data.hasMore ?? before?.hasMoreEvents ?? false,
      historyVerified: true,
      cachedAt: Date.now()
    })
    const update = {}
    if (before && snapshot.queuedTurns !== before.queuedTurns) invalidateQueuedTurnsRequests(session.id)
    if (snapshot !== before) update.snapshots = { ...previous.snapshots, [session.id]: snapshot }
    const pending = previous.pendingTurnSubmissions[session.id]
    if (pending && pendingTurnSubmissionAccepted(pending, events)) {
      update.pendingTurnSubmissions = { ...previous.pendingTurnSubmissions }
      delete update.pendingTurnSubmissions[session.id]
    }
    const switched = previous.selectedSessionId !== session.id
    if (switched || data.routeTargets || snapshot.session !== before?.session) {
      update.sessions = [...(data.routeTargets ?? previous.sessions).filter(target => target.id !== session.id), snapshot.session]
    }
    if (switched) Object.assign(update, {
      initialized: true, connected: true, activeProfileId: previous.activeProfileId || 'ide', profileGeneration: previous.profileGeneration || 1,
      selectedSessionId: session.id, chatPanes: { primary: session.id, secondary: null }, focusedChatPane: 'primary',
      selectSession: async id => { vscode.postMessage({ kind: 'selectChat', sessionId: id }) },
      selectSessionInPane: async id => { vscode.postMessage({ kind: 'selectChat', sessionId: id }) }
    })
    if (snapshot.events !== before?.events && events.some(event => (
      event.type === 'turn_started' || event.type === 'turn_finished' || event.type === 'turn_stopped'
    ))) {
      // A late older page must not apply its terminal event over the live tail.
      const active = snapshot.events.reduce(updateActiveSessions, previous.activeSessionIds)
      if (active.has(session.id) !== previous.activeSessionIds.has(session.id)) update.activeSessionIds = active
    }
    return Object.keys(update).length ? update : previous
  })
}

export function Chat() {
  const session = useAppStore(state => state.sessions.find(value => value.id === state.selectedSessionId))
  const health = useAppStore(state => state.health)
  const connected = useAppStore(state => state.connected)
  const error = useAppStore(state => state.error)
  const profileId = useAppStore(state => state.activeProfileId)
  const profileGeneration = useAppStore(state => state.profileGeneration)
  const serverIdentity = useAppStore(state => state.profiles.find(profile => profile.id === state.activeProfileId)?.serverIdentity)
  const [sideChat] = useState(() => new SideChatController())
  const [sideChatTarget, setSideChatTarget] = useState(null)
  const sideChatKey = JSON.stringify([profileId, profileGeneration, session?.id])
  useEffect(() => () => sideChat.reset(), [sideChat])
  const [readyId, setReadyId] = useState('')
  const [drop, setDrop] = useState(false)
  const [tabs, setTabs] = useState([])
  const current = useRef('')
  const copiedSelection = useRef(null)
  const resolvePastedText = React.useCallback(text => {
    const selection = copiedSelection.current
    if (!selection || text.replace(/\r\n/g, '\n') !== selection.text.replace(/\r\n/g, '\n')) return undefined
    const lines = selection.start === selection.end ? String(selection.start) : `${selection.start}-${selection.end}`
    return workspaceMentionText(`${selection.path}:${lines}`)
  }, [])
  const appendWorkspaceUris = async (uris, source) => {
    const state = useAppStore.getState(), id = current.current
    const scope = captureWorkspaceScope(state)
    const items = await bridge.rpc('workspace.drop', { uris: [...new Set(uris)] })
    const now = useAppStore.getState()
    if (now.selectedSessionId !== id || JSON.stringify(captureWorkspaceScope(now)) !== JSON.stringify(scope)) return
    if (scope) appendComposerDraft(source, scope, id, items.map(item => workspaceMentionText(item.path, item.kind)).join(' ') + '\n')
    source.querySelector('.composer textarea')?.focus()
  }

  useEffect(() => {
    const receive = ({ data }) => {
      if (data.kind === 'draft.flush') {
        if (data.sessionId !== current.current) { vscode.postMessage({ kind: 'draft.flushed', requestId: data.requestId, sessionId: data.sessionId, error: 'The selected chat changed.' }); return }
        void flushActiveWorkspace().then(() => vscode.postMessage({ kind: 'draft.flushed', requestId: data.requestId, sessionId: data.sessionId }), error => vscode.postMessage({ kind: 'draft.flushed', requestId: data.requestId, sessionId: data.sessionId, error: String(error) }))
        return
      }
      if (data.kind === 'workspace.copiedSelection') { copiedSelection.current = data.selection; return }
      if (data.kind === 'tabs') { setTabs(data.tabs || []); return }
      if (data.kind === 'workspace.drop' && Array.isArray(data.uris)) {
        const source = document.querySelector('.ide-shared-chat')
        if (source) void appendWorkspaceUris(data.uris, source).catch(report)
        return
      }
      if (data.kind === 'renderer.event') {
        if (data.name === 'server:sync') {
          const state = useAppStore.getState(), payload = data.payload
          if (payload.sessionId === current.current && payload.profileId === state.activeProfileId && payload.profileGeneration === state.profileGeneration) {
            useAppStore.setState({ syncStatus: payload.state, syncError: payload.error || null,
              syncBySession: { ...state.syncBySession, [payload.sessionId]: { status: payload.state, error: payload.error || null } } })
          }
        }
        bridge.emit(data.name, data.payload); return
      }
      if (data.kind === 'rpc.response') { bridge.receive(data); return }
      if (data.kind === 'events') {
        const switched = current.current !== data.session?.id
        if (switched) { current.current = data.session.id; setReadyId(''); setSideChatTarget(null) }
        hydrate(data)
        if (switched) void bridge.call('context').then(context => {
          if (context.session.id !== current.current) return
          if (context.locale) setLocale(context.locale)
          useAppStore.setState(previous => ({ drafts: { ...previous.drafts, [context.session.id]: previous.drafts[context.session.id] ?? context.draft ?? '' }, chatReferencesBySession: { ...previous.chatReferencesBySession, [context.session.id]: previous.chatReferencesBySession[context.session.id] ?? context.chatReferences ?? [] }, health: context.health, runtimeCatalog: context.runtimeCatalog, activeProfileId: context.profileId, profileGeneration: context.profileGeneration,
            syncStatus: context.syncStatus || 'idle', syncBySession: { ...previous.syncBySession, [context.session.id]: { status: context.syncStatus || 'idle', error: null } },
            profiles: [{ id: context.profileId, name: 'Folio IDE', connectionState: 'online', serverIdentity: context.serverIdentity ?? null, hasAccessToken: false }] }))
          setReadyId(context.session.id)
        }).catch(report)
      }
      if (data.kind === 'composer.runtime' && data.sessionId === current.current) void bridge.call('context').then(context => {
        if (context.session.id === current.current) useAppStore.setState({ health: context.health, runtimeCatalog: context.runtimeCatalog })
      }).catch(report)
      if (data.kind === 'connection') {
        useAppStore.setState(state => ({ connected: data.connected, ...(!data.connected && current.current ? {
          syncStatus: 'reconnecting', syncBySession: { ...state.syncBySession, [current.current]: { status: 'reconnecting', error: null } }
        } : {}) }))
        if (!data.connected) bridge.cancelPending()
      }
      if (data.kind === 'error') report(data.error)
    }
    const reviewDiff = event => { if (event.detail?.sessionId === current.current) vscode.postMessage({ kind: 'review.open', sessionId: current.current, runId: event.detail.runId, path: event.detail.path }) }
    const openFile = event => {
      if (event.detail?.sessionId !== current.current) return
      if (event.detail.observedRunId) {
        vscode.postMessage({ kind: 'review.open', sessionId: current.current, runId: event.detail.observedRunId, path: event.detail.path, observed: true })
        return
      }
      const reference = event.detail.file ? { ...event.detail, path: event.detail.file.source_path } : event.detail
      if (reference.path) vscode.postMessage({ kind: 'file.open', sessionId: current.current, reference: { path: reference.path, line: reference.line, column: reference.column } })
    }
    const focus = event => { if (!event.detail?.sessionId || event.detail.sessionId === current.current) document.querySelector('.composer textarea')?.focus() }
    // Workbench commands (including Reload Window) leave the iframe before the
    // shared composer's debounced save. Reuse its ref-based flush at that edge.
    const flushOnBlur = () => { if (current.current) void flushActiveWorkspace().catch(report) }
    const failed = bridge.api.events.on('ide:error', report)
    window.addEventListener('message', receive)
    window.addEventListener('agentsdock:review-diff', reviewDiff)
    window.addEventListener('agentsdock:open-workspace-path', openFile)
    window.addEventListener('agentsdock:open-agent-file', openFile)
    window.addEventListener('agentsdock:focus-composer', focus)
    window.addEventListener('blur', flushOnBlur)
    vscode.postMessage({ kind: 'ready' })
    return () => { failed(); window.removeEventListener('message', receive); window.removeEventListener('agentsdock:review-diff', reviewDiff); window.removeEventListener('agentsdock:open-workspace-path', openFile); window.removeEventListener('agentsdock:open-agent-file', openFile); window.removeEventListener('agentsdock:focus-composer', focus); window.removeEventListener('blur', flushOnBlur) }
  }, [])
  const handleDrop = async event => {
    if (hasWorkspaceDragData(event.dataTransfer)) { setDrop(false); return }
    event.preventDefault(); event.stopPropagation(); setDrop(false)
    if (!session) return
    const source = event.currentTarget
    try {
      const transfer = event.dataTransfer
      // Code OSS's standard URI list contains only the first item. Its internal
      // list retains all files and directories from Explorer and editor tabs.
      const uris = (transfer.getData('application/vnd.code.uri-list') || transfer.getData('text/uri-list')).split(/\r?\n/).map(value => value.trim()).filter(value => value && !value.startsWith('#'))
      if (!uris.length && transfer.getData('ResourceURLs')) uris.push(...JSON.parse(transfer.getData('ResourceURLs')))
      if (uris.length) {
        await appendWorkspaceUris(uris, source)
      } else await useAppStore.getState().attachPathsForSession(session.id, await nativeFileRefsFromFiles(event.dataTransfer.files))
    } catch (error) { report(error) }
  }
  if (!session || readyId !== session.id) return <div className="ide-chat-loading">{error || 'Connecting to Folio…'}</div>
  return <TooltipProvider><ClaudeRuntimeProvider session={session} capability={health?.capabilities?.claude_controls}><CodexRuntimeProvider session={session} capability={health?.capabilities?.codex_controls}>
    <section className="chat-workspace ide-shared-chat" onDragOver={event => { if (Array.from(event.dataTransfer.types).some(type => ['Files', 'text/uri-list', 'application/vnd.code.uri-list', 'ResourceURLs', 'resourceurls'].includes(type))) { event.preventDefault(); event.stopPropagation(); event.dataTransfer.dropEffect = 'copy'; setDrop(true) } }} onDrop={handleDrop} onDragLeave={() => setDrop(false)}>
      <div className="ide-chat-header"><div className="ide-chat-tabs" role="tablist" aria-label="Open chats">{(tabs.length ? tabs : [{ id: session.id, title: session.title }]).map(tab => <div className={`ide-chat-tab${tab.id === session.id ? ' active' : ''}`} key={tab.id}>
        <button type="button" role="tab" aria-selected={tab.id === session.id} title={tab.title} onClick={() => vscode.postMessage({ kind: 'selectChat', sessionId: tab.id })} onKeyDown={event => {
          const index = tabs.findIndex(value => value.id === tab.id)
          const next = event.key === 'ArrowRight' ? (index + 1) % tabs.length : event.key === 'ArrowLeft' ? (index + tabs.length - 1) % tabs.length : event.key === 'Home' ? 0 : event.key === 'End' ? tabs.length - 1 : -1
          if (next >= 0 && tabs[next]) { event.preventDefault(); vscode.postMessage({ kind: 'selectChat', sessionId: tabs[next].id }); event.currentTarget.closest('[role=tablist]')?.querySelectorAll('[role=tab]')[next]?.focus() }
        }}>{tab.title}</button>
        <button type="button" className="ide-chat-tab-close" disabled={tabs.length <= 1} aria-label={`Close ${tab.title}`} title="Close tab (keeps chat)" onClick={() => vscode.postMessage({ kind: 'closeChatTab', sessionId: tab.id })}>×</button>
      </div>)}<button type="button" className="ide-chat-tab-refresh" title="Refresh chat" aria-label="Refresh chat" onClick={() => vscode.postMessage({ kind: 'refresh' })}>↻</button></div>
      {profileId && <SideChatPopover
        key={sideChatKey} session={session} scope={{ profileId, profileGeneration, serverIdentity }}
        controller={sideChat} open={sideChatTarget === sideChatKey} focusVersion={0}
        onOpenChange={open => setSideChatTarget(open ? sideChatKey : null)}
      />}</div>
      <ChatChangesSummary key={session.id} sessionId={session.id} load={() => bridge.rpc('review.summary')} />
      {error && <div role="alert" className="ide-chat-error">{error}<button onClick={() => useAppStore.getState().setError(null)}>×</button></div>}
      <div className="ide-shared-timeline"><CodeChangesAtEndContext.Provider value><FullChatMessagesContext.Provider value><Timeline sessionId={session.id} codeChangesAtEnd /></FullChatMessagesContext.Provider></CodeChangesAtEndContext.Provider></div>
      {!connected && <div role="status" className="ide-chat-error">Folio disconnected. Reopen this IDE from Folio.</div>}
      <Composer sessionId={session.id} dropActive={drop} writeDisabled={!connected} resolvePastedText={resolvePastedText} />
    </section>
    <AnswerFollowUp />
  </CodexRuntimeProvider></ClaudeRuntimeProvider></TooltipProvider>
}

// VS Code has a different native context menu; delegate image clipboard writes to Folio.
document.addEventListener('contextmenu', event => {
  const image = event.target instanceof Element ? event.target.closest('img') : null
  if (!image) return
  const state = useAppStore.getState(), id = state.selectedSessionId
  const fileId = bridge.mediaFileId(image.src)
  if (!id || !fileId) return
  event.preventDefault()
  const menu = document.createElement('button'); menu.className = 'ide-copy-image-menu'; menu.textContent = t('native.copyImage'); menu.style.left = `${Math.min(event.clientX, window.innerWidth - 120)}px`; menu.style.top = `${event.clientY}px`
  const close = () => menu.remove()
  menu.onclick = () => { void bridge.copyImage(fileId).catch(report); close() }
  document.body.append(menu); menu.focus(); menu.onblur = close; menu.onkeydown = event => { if (event.key === 'Escape') close() }
})

const root = document.getElementById('root')
if (root) createRoot(root).render(<Chat />)
