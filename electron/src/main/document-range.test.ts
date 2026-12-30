import { describe, it, expect } from 'vitest'
import { decodeRange } from './document-range'

describe('document response validation', () => {
  const part = (range: string, data = 'ab') => new Response(data, {
    status: 206, headers: { 'Content-Range': range, ETag: '"revision"' }
  })

  it('accepts a final short range and preserves the document version', async () => {
    const result = await decodeRange(part('bytes 2-3/4'), 2, 100)
    expect(result).toMatchObject({ size: 4, etag: '"revision"' })
    expect([...result.bytes]).toEqual([97, 98])
  })

  it('rejects mismatched offsets, truncated bytes and unexpected full responses', async () => {
    await expect(decodeRange(part('bytes 1-2/4'), 2, 4)).rejects.toThrow('invalid_document_range')
    await expect(decodeRange(part('bytes 2-3/4', 'a'), 2, 4)).rejects.toThrow('incomplete_document_range')
    await expect(decodeRange(new Response('abcd'), 2, 4)).rejects.toThrow('invalid_document_range')
    expect((await decodeRange(new Response('abcd'), 0, 2)).size).toBe(4)
  })
})
