import { useEffect, useState } from 'react'
import { t, useLocale } from '../lib/i18n'

export function WorkspaceVideoViewer({ source, label }: { source: string; label: string }) {
  useLocale()
  const [failed, setFailed] = useState(false)
  useEffect(() => setFailed(false), [source])
  return <div className="workspace-editor-image-viewer">
    {failed
      ? <div className="workspace-editor-loading">{t('editor.couldNotPlayThisVideo')}</div>
      : <video src={source} aria-label={label} controls preload="metadata" onError={() => setFailed(true)} />}
  </div>
}
