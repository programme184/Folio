import React, { useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { TooltipProvider } from '@radix-ui/react-tooltip'
import { Composer } from '@/components/Composer'
import { AnswerFollowUp } from '@/components/AnswerFollowUp'
import { Timeline } from '@/components/Timeline'
import { CodeReview } from '@/components/CodeReview'
import { CodexRuntimeProvider } from '@/components/CodexRuntimeContext'
import { ClaudeRuntimeProvider } from '@/components/ClaudeRuntimeContext'
import { useAppStore, pendingTurnSubmissionAccepted, updateActiveSessions } from '@/store/app-store'
import { setLocale, t } from '@shared/i18n'
import { nativeFileRefsFromFiles } from '@/lib/native-files'
import { appendComposerDraft } from '@/lib/composer-draft-append'
import { captureWorkspaceScope } from '@/lib/workspace-preferences'
import { workspaceMentionText, hasWorkspaceDragData } from '@/lib/workspace-file-mentions'
import { createIdeRendererBridge } from './renderer-bridge'
import '@/styles.css'
import 'highlight.js/styles/github-dark.css'
import 'katex/dist/katex.min.css'

const vscode = acquireVsCodeApi()
const bridge = createIdeRendererBridge(vscode)
window.agentsDock = bridge.api
const report = error => useAppStore.getState().setError(error instanceof Error ? error.message : String(error))

function hydrate(data) {
  const session = data.session
  bridge.select(session.id)
  useAppStore.setState(previous => {
    const pendingTurnSubmissions = { ...previous.pendingTurnSubmissions }
    if (pendingTurnSubmissions[session.id] && pendingTurnSubmissionAccepted(pendingTurnSubmissions[session.id], data.events || [])) delete pendingTurnSubmissions[session.id]
    return ({ pendingTurnSubmissions,
    initialized: true, connected: true, activeProfileId: previous.activeProfileId || 'ide', profileGeneration: previous.profileGeneration || 1,
    sessions: [...(data.routeTargets || []).filter(target => target.id !== session.id), session],
    selectedSessionId: session.id, chatPanes: { primary: session.id, secondary: null }, focusedChatPane: 'primary',
    activeSessionIds: (data.events || []).reduce((active, event) => updateActiveSessions(active, event), previous.activeSessionIds),
    selectSession: async id => { vscode.postMessage({ kind: 'selectChat', sessionId: id }) },
    selectSessionInPane: async id => { vscode.postMessage({ kind: 'selectChat', sessionId: id }) },
    snapshots: { ...previous.snapshots, [session.id]: { ...previous.snapshots[session.id], session, events: data.events || [], files: data.files || [], queuedTurns: previous.snapshots[session.id]?.queuedTurns || [], hasMoreEvents: data.hasMore, historyVerified: true, cachedAt: Date.now(), generation: (previous.snapshots[session.id]?.generation || 0) + 1 } }
  }) })
}

export function Chat() {
  const session = useAppStore(state => state.sessions.find(value => value.id === state.selectedSessionId))
  const health = useAppStore(state => state.health)
  const connected = useAppStore(state => state.connected)
  const error = useAppStore(state => state.error)
  const [review, setReview] = useState(null)
  const [readyId, setReadyId] = useState('')
  const [drop, setDrop] = useState(false)
  const current = useRef('')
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
      if (data.kind === 'workspace.drop' && Array.isArray(data.uris)) {
        const source = document.querySelector('.ide-shared-chat')
        if (source) void appendWorkspaceUris(data.uris, source).catch(report)
        return
      }
      if (data.kind === 'renderer.event') { bridge.emit(data.name, data.payload); return }
      if (data.kind === 'rpc.response') { bridge.receive(data); return }
      if (data.kind === 'events') {
        const switched = current.current !== data.session?.id
        if (switched) { current.current = data.session.id; setReadyId(''); setReview(null) }
        hydrate(data)
        if (switched) void bridge.call('context').then(context => {
          if (context.session.id !== current.current) return
          if (context.locale) setLocale(context.locale)
          useAppStore.setState(previous => ({ drafts: { ...previous.drafts, [context.session.id]: previous.drafts[context.session.id] ?? context.draft ?? '' }, chatReferencesBySession: { ...previous.chatReferencesBySession, [context.session.id]: previous.chatReferencesBySession[context.session.id] ?? context.chatReferences ?? [] }, health: context.health, runtimeCatalog: context.runtimeCatalog, activeProfileId: context.profileId, profileGeneration: context.profileGeneration,
            profiles: [{ id: context.profileId, name: 'Folio IDE', connectionState: 'online', serverIdentity: context.profileId, hasAccessToken: false }] }))
          setReadyId(context.session.id)
        }).catch(report)
        const owner = current.current
        void bridge.preloadMedia(data.files || []).then(() => { if (current.current === owner) { useAppStore.setState(state => ({ snapshots: { ...state.snapshots, [owner]: { ...state.snapshots[owner], files: state.snapshots[owner].files.map(file => ({ ...file })) } } })) } })
      }
      if (data.kind === 'composer.runtime' && data.sessionId === current.current) void bridge.call('context').then(context => {
        if (context.session.id === current.current) useAppStore.setState({ health: context.health, runtimeCatalog: context.runtimeCatalog })
      }).catch(report)
      if (data.kind === 'connection') { useAppStore.setState({ connected: data.connected }); if (!data.connected) bridge.cancelPending() }
      if (data.kind === 'error') report(data.error)
    }
    const reviewDiff = event => { if (event.detail?.sessionId === current.current) setReview(event.detail) }
    const openFile = event => {
      if (event.detail?.sessionId !== current.current) return
      const reference = event.detail.file ? { path: event.detail.file.source_path } : event.detail
      if (reference.path) vscode.postMessage({ kind: 'file.open', reference })
    }
    const focus = event => { if (!event.detail?.sessionId || event.detail.sessionId === current.current) document.querySelector('.composer textarea')?.focus() }
    const failed = bridge.api.events.on('ide:error', report)
    window.addEventListener('message', receive)
    window.addEventListener('agentsdock:review-diff', reviewDiff)
    window.addEventListener('agentsdock:open-workspace-path', openFile)
    window.addEventListener('agentsdock:open-agent-file', openFile)
    window.addEventListener('agentsdock:focus-composer', focus)
    vscode.postMessage({ kind: 'ready' })
    return () => { failed(); window.removeEventListener('message', receive); window.removeEventListener('agentsdock:review-diff', reviewDiff); window.removeEventListener('agentsdock:open-workspace-path', openFile); window.removeEventListener('agentsdock:open-agent-file', openFile); window.removeEventListener('agentsdock:focus-composer', focus) }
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
      <header className="chat-header"><strong>{session.title}</strong><button type="button" onClick={() => vscode.postMessage({ kind: 'refresh' })}>↻</button></header>
      {error && <div role="alert" className="ide-chat-error">{error}<button onClick={() => useAppStore.getState().setError(null)}>×</button></div>}
      <div className="ide-shared-timeline"><Timeline sessionId={session.id} /></div>
      {!connected && <div role="status" className="ide-chat-error">Folio disconnected. Reopen this IDE from Folio.</div>}
      <Composer sessionId={session.id} dropActive={drop} writeDisabled={!connected} />
      {review && <div className="ide-review-host"><CodeReview target={review} onClose={() => setReview(null)} /></div>}
    </section>
    <AnswerFollowUp />
  </CodexRuntimeProvider></ClaudeRuntimeProvider></TooltipProvider>
}

// VS Code has a different native context menu; delegate image clipboard writes to Folio.
document.addEventListener('contextmenu', event => {
  const image = event.target instanceof Element ? event.target.closest('img') : null
  if (!image) return
  const state = useAppStore.getState(), id = state.selectedSessionId
  const file = state.snapshots[id]?.files.find(file => bridge.api.files.mediaURL(state.activeProfileId, state.profileGeneration, id, file.id) === image.src)
  if (!file) return
  event.preventDefault()
  const menu = document.createElement('button'); menu.className = 'ide-copy-image-menu'; menu.textContent = t('native.copyImage'); menu.style.left = `${Math.min(event.clientX, window.innerWidth - 120)}px`; menu.style.top = `${event.clientY}px`
  const close = () => menu.remove()
  menu.onclick = () => { void bridge.copyImage(file.id).catch(report); close() }
  document.body.append(menu); menu.focus(); menu.onblur = close; menu.onkeydown = event => { if (event.key === 'Escape') close() }
})

const root = document.getElementById('root')
if (root) createRoot(root).render(<Chat />)
