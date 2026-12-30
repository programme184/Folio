import { useMemo } from 'react'
import { t } from '@shared/i18n'
import { paperWorkspaceMarkKey } from '@shared/paper-passages'
import { sideQuestionsAvailable } from '@shared/side-questions'
import type { Session, WorkspaceProfileScope } from '@shared/types'
import { useLocale } from '../lib/i18n'
import { useAppStore } from '../store/app-store'
import { workspaceNoteFiles, type PaperNoteSource } from './paper-notes'
import { usePaperAsk } from './paper-ask'
import { PaperDocument } from './PaperDocument'
import './PaperShelf.css'

export function WorkspacePaperViewer({ source, documentPath, label, kind, path, session, scope, workspaceRoot, notesEnabled = false, onAsk }: {
  source: string
  documentPath: string
  label: string
  kind: 'artifact' | 'workspace'
  path: string
  session: Session
  scope: WorkspaceProfileScope | null
  workspaceRoot: string
  notesEnabled?: boolean
  onAsk?: (draft: string, submit?: boolean) => void | Promise<void>
}) {
  useLocale()
  const data = useMemo(() => scope && ({ scope, kind, path, sessionId: session.id }),
    [scope?.profileId, scope?.profileGeneration, scope?.serverIdentity, kind, path, session.id])
  const markSource = useMemo<[string, string, string]>(() =>
    [scope?.profileId ?? 'local', workspaceRoot, documentPath], [scope?.profileId, workspaceRoot, documentPath])
  const notes = useMemo<PaperNoteSource | null>(() => notesEnabled
    ? { key: `${session.id}:${documentPath}`, files: workspaceNoteFiles(session.id, documentPath) }
    : null, [notesEnabled, session.id, documentPath])
  const sideScope = scope
    ? { profileId: scope.profileId, profileGeneration: scope.profileGeneration, serverIdentity: scope.serverIdentity }
    : null
  const { canAsk, askPassage } = usePaperAsk(session, sideScope, onAsk ? question => onAsk(question, true) : undefined)
  const askInChat = (quote: string) => {
    if (onAsk && sideQuestionsAvailable(useAppStore.getState().health, session.backend)) {
      onAsk(quote)
      return
    }
    useAppStore.getState().setDraftForSession(session.id, quote)
  }
  return <div className="workspace-editor-pdf-viewer" role="region" aria-label={t('editor.pdfPreviewOf', { name: label })}>
    {!data && <div className="workspace-editor-loading">{t('papers.loadFailed')}</div>}
    {data && <PaperDocument
      key={source}
      data={data}
      documentKey={paperWorkspaceMarkKey(...markSource)}
      markSource={markSource}
      notes={notes}
      canAsk={canAsk}
      askPassage={askPassage}
      onAsk={askInChat}
    />}
  </div>
}
