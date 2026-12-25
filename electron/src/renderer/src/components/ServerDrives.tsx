import { HardDrive } from 'lucide-react'
import { t } from '@shared/i18n'

export function ServerDrives({ drives, path, disabled, navigate }: {
  drives?: string[]
  path: string
  disabled: boolean
  navigate: (root: string) => void
}) {
  if (!drives?.length) return null
  return <div className="server-drives" role="group" aria-label={t('ui.serverDrives')}>
    <span>{t('ui.serverDrives')}</span>
    {drives.map(root => <button key={root} type="button" disabled={disabled}
      title={root} aria-pressed={path.slice(0, 2).toUpperCase() === root.slice(0, 2).toUpperCase()}
      onClick={() => navigate(root)}>
      <HardDrive size={14} aria-hidden="true" />{root.slice(0, 2)}
    </button>)}
  </div>
}
