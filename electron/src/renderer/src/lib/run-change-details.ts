import type { CodeDiffFileSummary, Event, TimelineTracePage } from '@shared/types'
import { extractUnifiedDiff, parseReviewableDiff, type CodeReviewTarget } from './timeline'
import { summarizeRunChanges } from './code-change-summary'

export interface RunChangeDetails extends CodeReviewTarget {
  shellCommands: number
  workspaceFiles: CodeDiffFileSummary[]
}

const shellTools = new Set(['bash', 'exec_command', 'shell', 'shell_command', 'terminal'])

export async function loadRunChangeDetails(sessionId: string, runId: string, anchor: number, cwd: string | null | undefined,
  trace: (after: number) => Promise<TimelineTracePage>, seed: Event[] = []): Promise<RunChangeDetails> {
  const events = new Map(seed.filter(event => event.session_id === sessionId && event.run_id === runId).map(event => [event.id, event]))
  let after = 0
  for (let page = 0; page < 100; page++) {
    const result = await trace(after)
    for (const event of result.events) if (event.session_id === sessionId && event.run_id === runId) events.set(event.id, event)
    if (!result.has_more) {
      const ordered = [...events.values()].sort((a, b) => a.seq - b.seq)
      const target = summarizeRunChanges(ordered, sessionId, cwd)[0]
      const workspaceFiles = ordered.findLast(event => event.type === 'workspace_changes_observed')?.diff_files ?? []
      const canonical = ordered.some(event => event.type === 'code_diff')
      const source = canonical ? undefined : extractUnifiedDiff(ordered)
      if (target) return { ...target, source, shellCommands: 0, workspaceFiles }
      const files = parseReviewableDiff(source ?? '')
      const commandIds = new Set<string>()
      if (!files.length) for (const event of ordered) {
        if (event.type === 'tool_finished' && shellTools.has(event.tool?.name.toLowerCase() ?? '')) {
          commandIds.add(event.tool_id || event.tool?.id || event.id)
        }
      }
      return { sessionId, runId, source, files, shellCommands: commandIds.size, workspaceFiles, additions: files.reduce((n, f) => n + f.additions, 0), deletions: files.reduce((n, f) => n + f.deletions, 0) }
    }
    if (!result.next_after || result.next_after <= after) throw new Error('Incomplete change history.')
    after = result.next_after
  }
  throw new Error('Change history is too large to finish. Try again.')
}
