import { expect, it } from 'vitest'
import { composerRuntimeChoices } from './composer-runtime'
import type { RuntimeCatalog, Session } from './types'
it('uses pending next-turn settings and the same advertised catalog as the main composer', () => {
  const catalog = { backends: { codex: { models: [{ value: 'first', label: 'First' }, { value: 'second', label: 'Second' }], efforts: [{ value: 'high', label: 'High' }] } } } as RuntimeCatalog
  const active = { id: 'one', backend: 'codex', model: 'first', codex_provider_control: { pending: true, requested_provider: 'default', requested_model: 'second', requested_effort: 'high' } } as Session
  const result = composerRuntimeChoices(catalog, active)
  expect(result.session.model).toBe('second')
  expect(result.models.map(option => option.value)).toEqual(['', 'first', 'second'])
  expect(result.efforts.some(option => option.value === 'high')).toBe(true)
})
