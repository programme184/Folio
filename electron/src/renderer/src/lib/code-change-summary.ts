import type { Event, CodeDiffFileSummary } from '@shared/types'
import { summarizeStructuredToolDiff, type CodeReviewTarget } from './timeline'

/** Canonical records can be cumulative or partial: retain the latest value per path. */
export function summarizeRunChanges(events: Event[], sessionId: string, cwd?: string | null): CodeReviewTarget[] {
  const runs = new Map<string, Event[]>()
  for (const event of events) if (event.run_id) {
    const group = runs.get(event.run_id) ?? []; group.push(event); runs.set(event.run_id, group)
  }
  const key = (path: string) => {
    const normalized = path.replace(/\\/g, '/')
    const root = cwd?.replace(/\\/g, '/').replace(/\/$/, '')
    return root && normalized.startsWith(root + '/') ? normalized.slice(root.length + 1) : normalized
  }
  return [...runs].flatMap(([runId, group]) => {
    const files = new Map<string, CodeDiffFileSummary>()
    for (const file of summarizeStructuredToolDiff(group)?.files ?? []) files.set(key(file.path), file)
    for (const event of [...group].sort((a, b) => a.seq - b.seq)) if (event.type === 'code_diff') {
      for (const file of event.diff_files ?? []) files.set(key(file.path), file)
    }
    if (!files.size) return []
    const list = [...files].map(([path, file]) => ({ ...file, path }))
    return [{ sessionId, runId, files: list, additions: list.reduce((n, f) => n + (f.additions ?? 0), 0), deletions: list.reduce((n, f) => n + (f.deletions ?? 0), 0) }]
  })
}
