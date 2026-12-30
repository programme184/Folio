import type { DocumentChunk } from '../shared/document-range'

export async function decodeRange(response: Response, start: number, end: number): Promise<DocumentChunk> {
  const range = parseArtifactContentRange(response.headers.get('Content-Range'))
  const etag = response.headers.get('ETag')
  // Older servers may ignore Range on the initial request.
  if (response.status === 200 && start === 0 && !range) {
    const bytes = await readLimitedPreview(response)
    return { bytes, size: bytes.length, etag }
  }
  if (response.status !== 206 || !range || range.start !== start ||
      range.end !== Math.min(end, range.total) - 1 || range.total > PREVIEW_BYTE_LIMIT) {
    await response.body?.cancel().catch(() => undefined)
    throw new Error('invalid_document_range')
  }
  const length = range.end - start + 1
  const bytes = await readLimitedPreview(response, length)
  if (bytes.length !== length) throw new Error('incomplete_document_range')
  return { bytes, size: range.total, etag }
}

export const PREVIEW_BYTE_LIMIT = 100 * 1024 * 1024

export async function readLimitedPreview(response: Response, limit = PREVIEW_BYTE_LIMIT): Promise<Uint8Array> {
  if (!response.ok) {
    await response.body?.cancel().catch(() => undefined)
    throw new Error(`preview_unavailable:${response.status}`)
  }
  const declared = Number(response.headers.get('content-length'))
  if (Number.isFinite(declared) && declared > limit) {
    await response.body?.cancel().catch(() => undefined)
    throw new Error('preview_too_large')
  }
  if (!response.body) {
    const bytes = new Uint8Array(await response.arrayBuffer())
    if (bytes.byteLength > limit) throw new Error('preview_too_large')
    return bytes
  }
  const reader = response.body.getReader()
  const chunks: Uint8Array[] = []
  let total = 0
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      if (!value) continue
      total += value.byteLength
      if (total > limit) throw new Error('preview_too_large')
      chunks.push(value)
    }
  } catch (error) {
    await reader.cancel().catch(() => undefined)
    throw error
  }
  if (chunks.length === 1 && chunks[0].byteLength === chunks[0].buffer.byteLength) return new Uint8Array(chunks[0].buffer)
  const bytes = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    bytes.set(chunk, offset)
    offset += chunk.byteLength
  }
  return bytes
}

export function parseArtifactContentRange(value: string | null): { start: number; end: number; total: number } | null {
  const match = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(value?.trim() ?? '')
  if (!match) return null
  const start = Number(match[1])
  const end = Number(match[2])
  const total = Number(match[3])
  if (
    !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || !Number.isSafeInteger(total)
    || start < 0 || end < start || total < 1 || end >= total
  ) return null
  return { start, end, total }
}
