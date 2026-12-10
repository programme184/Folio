import { describe, expect, it } from 'vitest'
import { ideEventBelongsToOwner, parseIdeEvent } from './ide-bridge'

describe('IDE bridge ownership', () => {
  const owner = { serverIdentity: 'server-a', profileGeneration: 2, root: '/project', instanceId: 'ide-a' }

  it('rejects events from another workbench or server generation', () => {
    const event = parseIdeEvent({ version: 1, instanceId: 'ide-a', kind: 'file.active', path: 'src/app.ts', line: 2 })
    expect(event).not.toBeNull()
    expect(ideEventBelongsToOwner(event!, owner, owner)).toBe(true)
    expect(ideEventBelongsToOwner(event!, { ...owner, profileGeneration: 3 }, owner)).toBe(false)
    expect(ideEventBelongsToOwner(event!, { ...owner, serverIdentity: 'server-b' }, owner)).toBe(false)
    expect(ideEventBelongsToOwner({ ...event!, instanceId: 'ide-b' }, owner, owner)).toBe(false)
  })

  it('rejects malformed cross-workbench messages', () => {
    expect(parseIdeEvent({ version: 1, instanceId: 'ide-a', kind: 'file.active', path: 'a', line: 0 })).toBeNull()
    expect(parseIdeEvent({ version: 2, instanceId: 'ide-a', kind: 'ready', root: '/project' })).toBeNull()
    expect(parseIdeEvent({ version: 1, instanceId: 'ide-a', kind: 'error', code: 'failed', message: 'retry' })).not.toBeNull()
  })
})
