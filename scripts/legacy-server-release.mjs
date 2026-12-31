import { execFileSync } from 'node:child_process'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { GitHubClient } from './direct-release-mirror.mjs'
import { validateElectronReleaseVersion } from './validate_electron_release_version.mjs'
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const PRIMARY = 'ZhengyiLuo/AgentsDock'
export const LEGACY_REPOSITORY = 'ZhengyiLuo/AgentsServer'
const SHA = /^[a-f0-9]{40}$/
const need = (condition, message) => { if (!condition) throw new Error(message) }

function identity(options) {
  validateElectronReleaseVersion(options.version, options.track, [])
  need(SHA.test(options.sourceSha) && SHA.test(options.exportSha), 'Explicit canonical and standalone export commit SHAs are required.')
  need(/^(main|release\/[A-Za-z0-9][A-Za-z0-9._/-]*)$/.test(options.sourceRef) && !options.sourceRef.includes('..') && !options.sourceRef.includes('//') && !/[/.]$/.test(options.sourceRef) && !options.sourceRef.split('/').some(part => part.endsWith('.lock')), 'Source must be main or a reviewed release branch.')
  need(options.acceptedManifestSha256 === undefined || /^[a-f0-9]{64}$/.test(options.acceptedManifestSha256), 'Accepted npm descriptor hash must be a full SHA-256.')
}
export function verifyExportSource(options, { client = new GitHubClient(), execute = execFileSync, repositoryDirectory = ROOT } = {}) {
  identity(options)
  const git = (...args) => {
    try { return execute('git', ['-C', repositoryDirectory, ...args], { encoding: 'utf8', timeout: 30000, maxBuffer: 16384, stdio: ['ignore', 'pipe', 'pipe'] }).trim() }
    catch { throw new Error('The reviewed canonical source and server subtree must be present locally.') }
  }
  need(git('rev-parse', '--verify', '--end-of-options', `${options.sourceSha}^{commit}`) === options.sourceSha, 'Local canonical source identity differs.')
  const rootTree = git('rev-parse', `${options.sourceSha}^{tree}`)
  const serverTree = git('rev-parse', `${options.sourceSha}:server`)
  need(SHA.test(rootTree) && SHA.test(serverTree) && git('cat-file', '-t', serverTree) === 'tree', 'Canonical server subtree is invalid.')
  const canonical = client.optional(`repos/${PRIMARY}/git/commits/${options.sourceSha}`)
  need(canonical?.sha === options.sourceSha && canonical.tree?.sha === rootTree, 'Canonical source is not the exact public commit.')
  const ancestry = client.optional(`repos/${PRIMARY}/compare/${options.sourceSha}...${encodeURIComponent(options.sourceRef)}`)
  need(['ahead', 'identical'].includes(ancestry?.status) && ancestry.merge_base_commit?.sha === options.sourceSha, 'Canonical source is not on the reviewed public branch.')
  const exported = client.optional(`repos/${LEGACY_REPOSITORY}/git/commits/${options.exportSha}`)
  need(exported?.sha === options.exportSha && exported.tree?.sha === serverTree, 'Standalone export must already exist publicly with the exact canonical server tree.')
  return { sourceSha: options.sourceSha, exportSha: options.exportSha, serverTree }
}
