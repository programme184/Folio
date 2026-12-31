'use strict'

function connectionLink({ serverUrl, serverUrls, accessToken, name, serverIdentity }) {
  const values = serverUrls ?? [serverUrl]
  if (!Array.isArray(values) || !values.length || values.length > 6) throw new Error('Invalid server addresses.')
  const urls = [...new Set(values.map(value => {
    if (typeof value !== 'string' || /[\x00-\x20\x7f]/.test(value)) throw new Error('Invalid server address.')
    let url
    try { url = new URL(value) } catch { throw new Error('Invalid server address.') }
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) throw new Error('Invalid server address.')
    return url.toString().replace(/\/$/, '')
  }))]
  if (!accessToken || (serverUrls && !serverIdentity?.trim()) ||
      [accessToken, name, serverIdentity ?? ''].some(value => /[\x00-\x1f\x7f]/.test(value))) throw new Error('Invalid pairing details.')
  const fields = new URLSearchParams(serverUrls
    ? { v: '2', urls: JSON.stringify(urls), token: accessToken, name }
    : { v: '1', url: urls[0], token: accessToken, name })
  if (serverIdentity) fields.set('identity', serverIdentity)
  const link = `agentsdock://connect#${fields}`
  if (Buffer.byteLength(link) > 1800) throw new Error('Connection details are too long for a QR code.')
  return link
}

module.exports = { connectionLink }
