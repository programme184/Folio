import { expect, it } from 'vitest'
import { summarizeRunChanges } from './code-change-summary'
import type { Event } from '@shared/types'

it('merges partial canonical records with structured files without double counting snapshots', () => {
  const events = [
    { id: 'tool', seq: 1, type: 'tool_started', run_id: 'one', tool: { name: 'apply_patch', input: { changes: [{ path: '/project/new.ts', kind: 'add', diff: 'new content' }] } } },
    { id: 'a', seq: 2, type: 'code_diff', run_id: 'one', diff_files: [{ path: 'a.ts', additions: 1, deletions: 0 }] },
    { id: 'b', seq: 3, type: 'code_diff', run_id: 'one', diff_files: [{ path: 'b.ts', additions: 2, deletions: 1 }] },
    { id: 'c', seq: 4, type: 'code_diff', run_id: 'one', diff_files: [{ path: '/project/a.ts', additions: 3, deletions: 1 }] },
    { id: 'd', seq: 5, type: 'code_diff', run_id: 'two', diff_files: [{ path: 'other.ts', additions: 1, deletions: 0 }] }
  ] as Event[]
  const targets = summarizeRunChanges(events, 'chat', '/project')
  expect(targets).toHaveLength(2)
  expect(targets[0].files?.map(file => file.path)).toEqual(['new.ts', 'a.ts', 'b.ts'])
  expect(targets[0]).toMatchObject({ runId: 'one', additions: 6, deletions: 2 })
})
