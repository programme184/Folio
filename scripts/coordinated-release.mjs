#!/usr/bin/env node
// Public signed metadata only. Never reads npm credentials or publishes packages.
import { open } from 'node:fs/promises'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { constants, closeSync, fstatSync, mkdirSync, openSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

export const COORDINATED_ASSETS = ['agents-server-npm-manifest.json', 'agents-server-npm-manifest.sig']
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const MAX_ARCHIVE = 200 * 1024 * 1024
const need = (condition, message) => { if (!condition) throw new Error(message) }

function regular(path, limit) {
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NOFOLLOW || 0))
  try {
    const stat = fstatSync(fd)
    need(stat.isFile() && stat.size <= limit, 'Coordinated input must be a bounded regular file.')
    const bytes = readFileSync(fd)
    need(bytes.length <= limit, 'Coordinated input exceeds its size limit.')
    return bytes
  } finally { closeSync(fd) }
}

export function verifyCoordinatedBytes(bytes, signature, { version, track, sourceSha, publicKey = regular(join(ROOT, 'server/release-public-key.pem'), 4096) }) {
  need(bytes.length > 0 && bytes.length <= 8192 && signature.length === 64, 'Invalid coordinated descriptor or signature size.')
  const key = createPublicKey(publicKey)
  need(key.asymmetricKeyType === 'ed25519' && verify(null, bytes, key, signature), 'Invalid coordinated release signature.')
  const value = JSON.parse(bytes.toString('utf8'))
  need(/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.[1-9]\d*)?$/.test(version), 'Invalid coordinated release version.')
  need(value.schema === 2 && value.distribution === 'npm' && value.version === version && value.track === track && value.prerelease === (track === 'beta') && (version.includes('-') ? 'beta' : 'stable') === track, 'Coordinated app/server version or track differs.')
  need(/^[a-f0-9]{40}$/.test(sourceSha) && value.commit === sourceSha, 'Coordinated server source differs from the pinned app source.')
  need(Number.isSafeInteger(value.minimum_server_api_contract) && value.minimum_server_api_contract >= 1 && Number.isSafeInteger(value.api_contract_version) && value.api_contract_version >= value.minimum_server_api_contract, 'Invalid coordinated API compatibility metadata.')
  need(value.npm?.name === '@agentsdock/server' && value.npm?.version === version && typeof value.npm?.integrity === 'string' && value.npm.integrity.startsWith('sha512-'), 'Invalid coordinated npm identity.')
  const integrity = Buffer.from(value.npm.integrity.slice(7), 'base64')
  need(integrity.length === 64 && `sha512-${integrity.toString('base64')}` === value.npm.integrity, 'Invalid coordinated npm integrity.')
  const name = `server-${version}.tgz`
  need(value.archive?.name === name && value.archive?.url === `https://registry.npmjs.org/@agentsdock/server/-/${name}` && /^[a-f0-9]{64}$/.test(value.archive?.sha256) && Number.isSafeInteger(value.archive?.size) && value.archive.size > 0 && value.archive.size <= MAX_ARCHIVE, 'Invalid coordinated npm archive identity.')
  return value
}

export function verifyCoordinatedDirectory(directory, identity) {
  return verifyCoordinatedBytes(regular(join(directory, COORDINATED_ASSETS[0]), 8192), regular(join(directory, COORDINATED_ASSETS[1]), 64), identity)
}

// Read exact tarball bytes; npm metadata and dist-tags cannot authorize a release.
export async function verifyRegistryPayload(value, fetchImpl = fetch, archivePath) {
  const response = await fetchImpl(value.archive.url, { redirect: 'error', signal: AbortSignal.timeout(60000), headers: { Accept: 'application/octet-stream' } })
  need(response.ok && response.body, 'The signed npm package is not publicly available. Publish and verify it before exposing the desktop release.')
  const sha256 = createHash('sha256'), sha512 = createHash('sha512')
  let size = 0
  const reader = response.body.getReader()
  const destination = archivePath ? await open(archivePath, 'wx', 0o600) : null
  try {
    for (;;) {
      const chunk = await reader.read()
      if (chunk.done) break
      size += chunk.value.length
      need(size <= value.archive.size && size <= MAX_ARCHIVE, 'Published npm payload exceeds the signed size.')
      sha256.update(chunk.value); sha512.update(chunk.value)
      if (destination) await destination.writeFile(chunk.value)
    }
    need(size === value.archive.size && sha256.digest('hex') === value.archive.sha256 && `sha512-${sha512.digest('base64')}` === value.npm.integrity, 'Published npm payload differs from the signed descriptor.')
  } finally { await reader.cancel().catch(() => {}); reader.releaseLock(); await destination?.close() }
}

// GitHub public assets redirect to its HTTPS asset CDN. No credentials are sent.
export function verifyLegacyBridge(bytes, signature, npmManifest, publicKey = regular(join(ROOT, 'server/release-public-key.pem'), 4096)) {
  need(bytes.length > 0 && bytes.length <= 8192 && signature.length === 64, 'Invalid standalone bridge descriptor size.')
  const key = createPublicKey(publicKey)
  need(key.asymmetricKeyType === 'ed25519' && verify(null, bytes, key, signature), 'Invalid standalone bridge signature.')
  const value = JSON.parse(bytes.toString('utf8'))
  need(value.schema === 1 && value.version === npmManifest.version && value.track === npmManifest.track && value.prerelease === (npmManifest.track === 'beta') && value.api_contract_version === npmManifest.api_contract_version, 'Standalone bridge version, track or API contract differs from the paired npm release.')
  // Subtree exports have another commit ID. Signed runtime bytes below, rather
  // than repository-specific commit IDs, establish source continuity.
  need(/^[a-f0-9]{40}$/.test(value.commit), 'Standalone bridge source identity is invalid.')
  const name = `agents-server-${value.version}.tar.gz`
  need(value.archive?.name === name && value.archive?.url === `https://github.com/ZhengyiLuo/AgentsServer/releases/download/v${value.version}/${name}` && /^[a-f0-9]{64}$/.test(value.archive?.sha256) && Number.isSafeInteger(value.archive?.size) && value.archive.size > 0 && value.archive.size <= MAX_ARCHIVE, 'Standalone bridge archive identity is invalid.')
  return value
}

// Historical paired artifacts cannot be promoted after the server installer retires.
export async function verifyPublishedServerPaths() {
  throw new Error('Paired server publication has been retired. Build a standalone desktop release.')
}

export function decodeCoordinatedInputs(manifestBase64, signatureBase64, identity, output) {
  if (!manifestBase64 && !signatureBase64) return false
  need(Boolean(manifestBase64) && Boolean(signatureBase64), 'Provide both signed coordinated descriptor inputs, or neither.')
  const decode = (text, maximum) => {
    need(typeof text === 'string' && text.length <= Math.ceil(maximum / 3) * 4, 'Coordinated base64 input exceeds its limit.')
    const bytes = Buffer.from(text, 'base64')
    need(bytes.toString('base64') === text, 'Coordinated inputs require canonical single-line base64.')
    return bytes
  }
  const bytes = decode(manifestBase64, 8192), signature = decode(signatureBase64, 64)
  const descriptor = verifyCoordinatedBytes(bytes, signature, identity)
  mkdirSync(output, { recursive: true })
  writeFileSync(join(output, COORDINATED_ASSETS[0]), bytes, { flag: 'wx' })
  writeFileSync(join(output, COORDINATED_ASSETS[1]), signature, { flag: 'wx' })
  return descriptor
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [command, directory] = process.argv.slice(2)
    need(['prepare', 'verify'].includes(command) && directory && process.argv.length === 4, 'Usage: coordinated-release.mjs prepare|verify DIRECTORY')
    const identity = { version: process.env.RELEASE_VERSION, track: process.env.RELEASE_TRACK, sourceSha: process.env.SOURCE_SHA }
    const value = command === 'prepare'
      ? decodeCoordinatedInputs(process.env.COORDINATED_MANIFEST_BASE64, process.env.COORDINATED_SIGNATURE_BASE64, identity, resolve(directory))
      : verifyCoordinatedDirectory(resolve(directory), identity)
    process.stdout.write(`coordinated_updates=${Boolean(value)}\n`)
  } catch (error) { process.stderr.write(`${error.message}\n`); process.exitCode = 1 }
}
