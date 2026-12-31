import { expect, it } from 'vitest'
import { ServerSetupManager } from './server-setup'

it('does not advertise or invoke the retired installer', async () => {
  const setup = new ServerSetupManager()
  expect(setup.capabilities()).toMatchObject({ available: false, local: false, ssh: false })
  await expect(setup.run({ target: 'local' }, () => {})).rejects.toThrow('retired')
})
