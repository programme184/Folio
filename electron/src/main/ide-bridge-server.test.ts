import { describe, expect, it, vi } from 'vitest'
import type { Session } from '../shared/types'

vi.mock('electron', () => ({ app: {} }))

import { ideProjectSessions, ideRouteReferences } from './ide-bridge-server'

describe('IDE project chat list', () => {
  it('shows only unarchived chats from the opened workspace in recent order', () => {
    const session = (id: string, cwd: string, updated_at: string, archived = false): Session => ({
      id, title: id, backend: 'codex', cwd, updated_at, archived
    })
    expect(ideProjectSessions([
      session('older', '/project', '2026-12-01'),
      session('elsewhere', '/other', '2026-12-09'),
      session('archived', '/project', '2026-12-08', true),
      session('newer', '/project', '2026-12-07')
    ], '/project').map(item => item.id)).toEqual(['newer', 'older'])
  })
})

it('accepts only an explicit route marker to an active other chat', () => {
  const target: Session = { id: 'peer', title: 'Peer', backend: 'codex', cwd: '/other', updated_at: '2026-12-09' }
  const reference = { session_id: target.id, display_title_snapshot: target.title, source_text_start: 0, source_text_end: 5, action: 'route', grant_intent: true }
  expect(ideRouteReferences([reference], '@Peer please reply', 'source', [target])).toEqual([reference])
  expect(() => ideRouteReferences([{ ...reference, grant_intent: false }], '@Peer please reply', 'source', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Peer please reply', 'peer', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Else please reply', 'source', [target])).toThrow()
  expect(() => ideRouteReferences([reference], '@Peer please reply', 'source', [{ ...target, archived: true }])).toThrow()
})

it('reverses only a matching recorded text modification and refuses later edits', async () => {
  const { ideReviewBefore } = await import('./ide-bridge-server')
  const diff = '--- a/example.ts\n+++ b/example.ts\n@@ -1,2 +1,2 @@\n const keep = 1\n-old\n+new\n'
  expect(ideReviewBefore(diff, 'example.ts', 'const keep = 1\nnew\n')).toBe('const keep = 1\nold\n')
  expect(() => ideReviewBefore(diff, 'example.ts', 'const keep = 1\nuser edit\n')).toThrow()
  expect(() => ideReviewBefore(diff.replace('--- a/example.ts', '--- /dev/null'), 'example.ts', 'const keep = 1\nnew\n')).toThrow()
})
