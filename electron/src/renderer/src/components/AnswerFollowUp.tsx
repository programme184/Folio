import { useEffect, useState } from 'react'
import { Copy, Reply } from 'lucide-react'
import { t } from '@shared/i18n'
import { paperQuotePreview } from '@shared/paper-passages'
import { useLocale } from '../lib/i18n'
import { useAppStore } from '../store/app-store'
import { appendComposerDraft } from '../lib/composer-draft-append'
import { captureWorkspaceScope } from '../lib/workspace-preferences'
import type { WorkspaceProfileScope } from '@shared/types'
import { formulaSelectionText } from './formula-copy'

interface FollowUpBar {
  source: HTMLElement
  sessionId: string | null
  scope: WorkspaceProfileScope | null
  text: string
  left: number
  top: number
}

function answerSelection(): FollowUpBar | null {
  const selection = window.getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null
  const node = selection.anchorNode
  const element = node instanceof Element ? node : node?.parentElement ?? null
  const markdown = element?.closest('.markdown')
  if (!element || !markdown?.closest('.message-row.assistant')) return null
  if (element.closest('.answer-followup')) return null
  let range: Range | null = null
  try { range = selection.getRangeAt(0) } catch { range = null }
  if (!range) return null
  const formula = formulaSelectionText(range)
  const text = (formula ?? selection.toString().replace(/\s+/g, ' ')).trim()
  if (!text) return null
  const rect = typeof range.getBoundingClientRect === 'function'
    ? range.getBoundingClientRect()
    : { left: 0, top: 0, width: 0, height: 0 }
  const host = element.getBoundingClientRect()
  const placed = rect.width > 0 || rect.height > 0
  if (!(markdown instanceof HTMLElement)) return null
  const state = useAppStore.getState()
  return {
    source: markdown, sessionId: state.selectedSessionId, scope: captureWorkspaceScope(state),
    text,
    left: placed ? rect.left + rect.width / 2 : host.left + 24,
    top: placed ? rect.top : host.top
  }
}

export function AnswerFollowUp() {
  useLocale()
  const [bar, setBar] = useState<FollowUpBar | null>(null)
  useEffect(() => {
    const update = () => setBar(answerSelection())
    update()
    document.addEventListener('selectionchange', update)
    window.addEventListener('scroll', update, true)
    return () => {
      document.removeEventListener('selectionchange', update)
      window.removeEventListener('scroll', update, true)
    }
  }, [])
  if (!bar) return null
  const quote = paperQuotePreview(bar.text)
  const copy = () => { void window.agentsDock.native.writeClipboard(bar.text) }
  const followUp = () => {
    const state = useAppStore.getState(), sessionId = state.selectedSessionId
    const scope = captureWorkspaceScope(state)
    if (!sessionId || sessionId !== bar.sessionId || !bar.source.isConnected
      || scope?.profileId !== bar.scope?.profileId || scope?.profileGeneration !== bar.scope?.profileGeneration
      || scope?.serverIdentity !== bar.scope?.serverIdentity) { setBar(null); return }
    const appended = scope && appendComposerDraft(bar.source, scope, sessionId, `> ${quote}\n\n`)
    if (!appended) {
      const current = state.drafts[sessionId] ?? ''
      const next = `${current.trimEnd()}${current.trim() ? '\n\n' : ''}> ${quote}\n\n`
      state.setDraftForSession(sessionId, next)
    }
    window.dispatchEvent(new CustomEvent('agentsdock:focus-composer', { detail: { sessionId } }))
    window.getSelection()?.removeAllRanges()
    setBar(null)
  }
  return (
    <div className="answer-followup" style={{ left: bar.left, top: bar.top }} role="toolbar" aria-label={t('answers.followUp')}>
      <button type="button" onMouseDown={event => event.preventDefault()} onClick={copy}><Copy size={14} />{t('papers.copy')}</button>
      <button type="button" onMouseDown={event => event.preventDefault()} onClick={followUp}><Reply size={14} />{t('answers.followUp')}</button>
    </div>
  )
}
