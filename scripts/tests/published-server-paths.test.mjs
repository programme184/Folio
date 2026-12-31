import assert from 'node:assert/strict'
import { test } from 'node:test'
import { verifyPublishedServerPaths } from '../coordinated-release.mjs'

test('rejects legacy paired server publication before downloading any artifact', async () => {
  await assert.rejects(verifyPublishedServerPaths(), /retired/)
})
