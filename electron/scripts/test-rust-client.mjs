// Bundle the actual desktop client into a disposable Electron main process.
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const [binary, cli] = process.argv.slice(2)
if (!binary || !cli) throw new Error('Expected paths to agentsd and Codex CLI')
const require = createRequire(import.meta.url)
const { buildSync } = createRequire(require.resolve('vite'))('esbuild')
const profile = mkdtempSync(join(tmpdir(), 'folio-rust-client-'))
try {
  const outfile = join(profile, 'main.cjs')
  buildSync({
    entryPoints: [fileURLToPath(new URL('./rust-client-entry.mjs', import.meta.url))],
    platform: 'node', bundle: true, external: ['electron'], outfile
  })
  const result = spawnSync(require('electron'), [outfile, '--enable-logging'], {
    stdio: 'inherit', windowsHide: true,
    env: { ...process.env, QA_PROFILE: profile, QA_AGENTS: resolve(binary), QA_CODEX: resolve(cli) }
  })
  if (result.error) throw result.error
  process.exitCode = result.status ?? 1
} finally {
  rmSync(profile, { recursive: true, force: true, maxRetries: 5 })
}
