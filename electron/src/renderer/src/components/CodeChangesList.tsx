import { createContext, useEffect, useState } from 'react'
import { getLocale } from '@shared/i18n'
import { useLocale } from '../lib/i18n'
import { FileText } from 'lucide-react'
import { timelineCount } from '../lib/timeline-labels'
import type { CodeReviewTarget } from '../lib/timeline'
import { loadRunChangeDetails, type RunChangeDetails } from '../lib/run-change-details'
import { useAppStore } from '../store/app-store'
import type { Event } from '@shared/types'
import { requestOpenWorkspacePath } from '../lib/workspace-file-links'

const runDetails = new Map<string, Promise<RunChangeDetails>>()

export function RunChangesFooter({ sessionId, runId, anchor, revision, cwd, events }: { sessionId: string; runId: string; anchor: number; revision: number; cwd?: string | null; events: Event[] }) {
  useLocale()
  const profileId = useAppStore(state => state.activeProfileId)
  const generation = useAppStore(state => state.profileGeneration)
  const identity = useAppStore(state => state.profiles.find(profile => profile.id === state.activeProfileId)?.serverIdentity)
  const zh = getLocale().startsWith('zh')
  const [target, setTarget] = useState<RunChangeDetails | null>(null)
  const [error, setError] = useState('')
  const [retry, setRetry] = useState(0)
  useEffect(() => {
    let cancelled = false
    setTarget(null); setError('')
    const key = JSON.stringify([profileId, generation, identity, sessionId, runId, anchor, revision, retry])
    let request = runDetails.get(key)
    if (!request) {
      request = loadRunChangeDetails(sessionId, runId, anchor, cwd, after => window.agentsDock.timeline.trace(sessionId, runId, anchor, after, 500), events)
      runDetails.set(key, request)
      while (runDetails.size > 128) runDetails.delete(runDetails.keys().next().value!)
      void request.catch(() => { runDetails.delete(key) })
    }
    void request.then(value => { if (!cancelled) setTarget(value) }, reason => { if (!cancelled) setError(String(reason)) })
    return () => { cancelled = true }
  }, [profileId, generation, identity, sessionId, runId, anchor, revision, cwd, retry])
  if (target && (target.files?.length || target.workspaceFiles.length)) return <>
    {Boolean(target.files?.length) && <CodeChangesList target={target} />}
    {target.workspaceFiles.length > 0 && <section className="code-changes-footer" aria-live="polite">
      <strong>{zh ? '本轮检测到的工作区变化' : 'Workspace changes observed during this turn'}</strong>
      <small style={{ display: 'block' }}>{zh ? '来自轮次前后的工作区对比，可能包含同时发生的其他编辑。' : 'From before and after workspace snapshots. May include concurrent edits.'}</small>
      {target.workspaceFiles.map(file => <button type="button" key={file.path} title={file.path}
        onClick={() => requestOpenWorkspacePath(sessionId, file.path, file.snapshot ? { observedRunId: runId } : {})}>
        <FileText size={14} /><span>{file.path}</span>{!file.binary && <> <b>+{file.additions ?? 0}</b> <i>-{file.deletions ?? 0}</i></>}
      </button>)}
    </section>}
  </>
  const shellCommands = target?.shellCommands ?? 0
  const status = error
    ? (zh ? '修改记录读取失败' : 'Could not load recorded changes')
    : !target
      ? (zh ? '正在读取本轮修改…' : 'Loading recorded changes…')
      : shellCommands > 0
        ? (zh
            ? `本轮执行了 ${shellCommands} 条命令，历史中没有可回看的文件差异。`
            : `${shellCommands} shell ${shellCommands === 1 ? 'command ran' : 'commands ran'} in this turn. The history contains no file diff.`)
        : (zh ? '没有已记录的文件差异' : 'No recorded file diffs')
  return <section className="code-changes-footer" aria-live="polite"><strong>{zh ? '本轮修改' : 'Turn changes'}</strong><small style={{ display: 'block' }}>{status}</small>{error && <button onClick={() => setRetry(value => value + 1)} title={error}>{zh ? '重试' : 'Retry'}</button>}</section>
}

export const CodeChangesAtEndContext = createContext(false)

/** Shared file summary; the host owns where the requested review opens. */
export function CodeChangesList({ target, cumulative = false, fileRuns = {} }: { target: CodeReviewTarget; cumulative?: boolean; fileRuns?: Record<string, string> }) {
  useLocale()
  const zh = getLocale().startsWith('zh')
  const label = cumulative ? (zh ? '本对话累计修改' : 'Chat changes') : (zh ? '本轮修改' : 'Turn changes')
  const open = (path?: string) => window.dispatchEvent(new CustomEvent('agentsdock:review-diff', { detail: { ...target, runId: path && fileRuns[path] || target.runId, path } }))
  return <section className="code-changes-footer" aria-label={timelineCount('editedFiles', target.files?.length ?? 0)}>
    <header><strong>{label} · {timelineCount('editedFiles', target.files?.length ?? 0)}</strong><span><b>+{target.additions ?? 0}</b> <i>-{target.deletions ?? 0}</i></span></header>
    {target.files?.map(file => <button type="button" key={file.path} title={file.path} onClick={() => open(file.path)}><FileText size={14} /><span>{file.path.split(/[\\/]/).pop() || file.path}</span><b>+{file.additions ?? 0}</b><i>-{file.deletions ?? 0}</i></button>)}
  </section>
}

export function ChatChangesSummary({ sessionId, load }: { sessionId: string; load: () => Promise<{ targets: CodeReviewTarget[]; complete: boolean }> }) {
  useLocale()
  const zh = getLocale().startsWith('zh')
  const [result, setResult] = useState<{ targets: CodeReviewTarget[]; complete: boolean } | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  useEffect(() => { setResult(null); setError(''); setBusy(false) }, [sessionId])
  const refresh = async () => {
    setBusy(true); setError('')
    try { setResult(await load()) } catch (error) { setError(String(error)) } finally { setBusy(false) }
  }
  const files = new Map<string, NonNullable<CodeReviewTarget['files']>[number]>(), fileRuns: Record<string, string> = {}
  for (const target of result?.targets ?? []) for (const file of target.files ?? []) {
    const previous = files.get(file.path)
    files.set(file.path, { ...file, additions: (previous?.additions ?? 0) + (file.additions ?? 0), deletions: (previous?.deletions ?? 0) + (file.deletions ?? 0) })
    fileRuns[file.path] = target.runId!
  }
  const list = [...files.values()]
  return <div className="ide-chat-change-summary"><button type="button" disabled={busy} onClick={() => void refresh()}>{busy ? (zh ? '正在读取修改记录…' : 'Loading change history…') : (zh ? '本对话累计修改 · 查看 / 刷新' : 'Chat changes · View / refresh')}</button>
    {error && <div role="alert">{error}</div>}
    {result && <><small>{zh ? '记录的增删次数累计，非当前净差异；点击文件查看最近一次修改。命令行写入可能未记录。' : 'Recorded edits, not net workspace changes. Click a file for its latest recorded edit. Shell writes may be unrecorded.'}{!result.complete && (zh ? ' 历史未全部读取。' : ' History is incomplete.')}</small><CodeChangesList cumulative fileRuns={fileRuns} target={{ sessionId, files: list, additions: list.reduce((n, f) => n + (f.additions ?? 0), 0), deletions: list.reduce((n, f) => n + (f.deletions ?? 0), 0) }} /></>}
  </div>
}
