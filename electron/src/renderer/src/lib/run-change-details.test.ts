import { expect, it, vi } from 'vitest'
import { loadRunChangeDetails } from './run-change-details'

it('reads every trace page and rejects foreign run records', async () => {
  const trace = vi.fn().mockResolvedValueOnce({ events: [{ id: 'wrong', seq: 1, session_id: 'elsewhere', run_id: 'run', type: 'code_diff', diff_files: [{ path: 'private.ts' }] }], has_more: true, next_after: 2 }).mockResolvedValueOnce({ events: [{ id: 'diff', seq: 3, session_id: 'chat', run_id: 'run', type: 'code_diff', diff_files: [{ path: 'actual.ts', additions: 2, deletions: 0 }] }], has_more: false })
  expect((await loadRunChangeDetails('chat', 'run', 1, '/project', trace)).files?.map(file => file.path)).toEqual(['actual.ts'])
  expect(trace.mock.calls).toEqual([[0], [2]])
})
it('does not present an incomplete trace as no changes', async () => {
  await expect(loadRunChangeDetails('chat', 'run', 1, '/project', async () => ({ events: [], has_more: true, next_after: null }))).rejects.toThrow('Incomplete')
})
it('preserves canonical file summaries when the trace endpoint only returns activity', async () => {
  const target = await loadRunChangeDetails('chat', 'run', 1, '/project', async () => ({ events: [], has_more: false, next_after: null }), [{ id: 'summary', seq: 2, ts: '2026-12-10T00:00:00Z', session_id: 'chat', run_id: 'run', type: 'code_diff', diff_files: [{ path: 'saved.ts', additions: 1, deletions: 0 }] }])
  expect(target.files?.map(file => file.path)).toEqual(['saved.ts'])
})
