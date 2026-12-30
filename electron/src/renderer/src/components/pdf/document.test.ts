import { describe, expect, it, vi, afterEach } from 'vitest'
import { openPDF } from './document'
import type { DocumentSource } from '@shared/document-range'

const mock = vi.hoisted(() => ({ load: vi.fn(), destroy: vi.fn() }))
vi.mock('pdfjs-dist', () => ({
  getDocument: mock.load,
  PDFDataRangeTransport: class {
    onDataRange = vi.fn()
  }
}))

const source: DocumentSource = { kind: 'shelf', root: '/papers', path: 'a.pdf' }
function fixture() {
  const reader = { read: vi.fn(), cancel: vi.fn(async () => {}) }
  vi.stubGlobal('agentsDock', { workspace: { documents: reader } })
  mock.load.mockImplementation(() => ({ promise: Promise.resolve({}), destroy: mock.destroy }))
  mock.destroy.mockResolvedValue(undefined)
  return reader
}
afterEach(() => {
  vi.unstubAllGlobals()
  vi.clearAllMocks()
})

describe('PDF document lifecycle', () => {
  it('merges opens, revalidates cached revisions and reopens changed documents', async () => {
    const reader = fixture()
    const chunk = { bytes: new Uint8Array([1]), size: 1, etag: '"1"' }
    reader.read.mockResolvedValue(chunk)
    const a = openPDF(source, vi.fn())
    const b = openPDF(source, vi.fn())
    const pdf = await a.promise
    expect(await b.promise).toBe(pdf)
    expect(reader.read).toHaveBeenCalledTimes(1)
    a.release()
    b.release()
    const c = openPDF(source, vi.fn())
    expect(await c.promise).toBe(pdf)
    expect(reader.read).toHaveBeenCalledTimes(2)
    expect(mock.load).toHaveBeenCalledTimes(1)
    c.release()
    reader.read.mockResolvedValue({ ...chunk, etag: '"2"' })
    const d = openPDF(source, vi.fn())
    expect(await d.promise).not.toBe(pdf)
    d.release()
  })

  it('cancels only when the last consumer closes', async () => {
    const reader = fixture()
    const pending = Promise.withResolvers<never>()
    reader.read.mockReturnValue(pending.promise)
    const a = openPDF(source, vi.fn())
    const b = openPDF(source, vi.fn())
    a.release()
    expect(reader.cancel).not.toHaveBeenCalled()
    b.release()
    expect(reader.cancel).toHaveBeenCalledTimes(1)
    pending.reject(new Error('cancelled'))
    await expect(b.promise).rejects.toThrow('cancelled')
  })

  it('rejects a changed range without mixing document versions', async () => {
    const reader = fixture()
    reader.read.mockResolvedValueOnce({ bytes: new Uint8Array([1]), size: 2, etag: '"3"' })
      .mockResolvedValueOnce({ bytes: new Uint8Array([2]), size: 2, etag: '"4"' })
    const failed = vi.fn()
    const entry = openPDF(source, failed)
    await entry.promise
    const range = mock.load.mock.calls[0][0].range
    range.requestDataRange(1, 2)
    range.requestDataRange(1, 2)
    await vi.waitFor(() => expect(failed).toHaveBeenCalledOnce())
    expect(reader.read).toHaveBeenCalledTimes(2)
    expect(range.onDataRange).not.toHaveBeenCalled()
    entry.release()
  })
})
