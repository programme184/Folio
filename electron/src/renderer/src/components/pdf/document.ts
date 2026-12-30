import { getDocument, PDFDataRangeTransport, type PDFDocumentProxy } from 'pdfjs-dist'
import { DOCUMENT_CHUNK_SIZE, type DocumentSource, type DocumentReader } from '@shared/document-range'

interface Entry {
  users: number
  loading: boolean
  pending: Map<string, Promise<void>>
  controller: AbortController
  promise: Promise<PDFDocumentProxy>
  destroy?: () => void
  errors: Set<() => void>
}

const cache = new Map<string, Entry>()
const openings = new Map<string, Entry>()

function dispose(entry: Entry) {
  if (entry.controller.signal.aborted) return
  entry.controller.abort()
  entry.destroy?.()
  for (const [key, value] of cache) if (value === entry) cache.delete(key)
}

function trim() {
  for (const entry of cache.values()) {
    if (cache.size <= 3) break
    if (!entry.users) dispose(entry)
  }
}

async function read(reader: DocumentReader, source: DocumentSource, signal: AbortSignal, start: number, end: number) {
  signal.throwIfAborted()
  const id = crypto.randomUUID()
  const cancel = () => { void reader.cancel(id).catch(() => undefined) }
  signal.addEventListener('abort', cancel, { once: true })
  try {
    const result = await reader.read(source, id, start, end)
    signal.throwIfAborted()
    return result
  } finally {
    signal.removeEventListener('abort', cancel)
  }
}

function start(entry: Entry, input: Parameters<typeof getDocument>[0]) {
  const task = getDocument(input)
  entry.destroy = () => { void task.destroy().catch(() => undefined) }
  return task.promise
}

// A warm open still checks the server revision. Unversioned responses are
// shared only while opening, never retained after the last viewer closes.
export function openPDF(data: DocumentSource | Uint8Array, onError: () => void) {
  const key = data instanceof Uint8Array ? null : JSON.stringify(data)
  let entry = key ? openings.get(key) : undefined
  if (!entry) {
    const result = Promise.withResolvers<PDFDocumentProxy>()
    const current: Entry = {
      controller: new AbortController(), users: 0, loading: true,
      errors: new Set(), pending: new Map(), promise: result.promise
    }
    const options = { useWasm: true, wasmUrl: new URL('./pdf-decoders/', document.baseURI).href }
    async function load() {
      if (data instanceof Uint8Array) return start(current, { ...options, data: data.slice() })
      const reader = window.agentsDock.workspace.documents
      const signal = current.controller.signal
      const first = await read(reader, data, signal, 0, DOCUMENT_CHUNK_SIZE)
      const version = first.etag && !first.etag.startsWith('W/') ? JSON.stringify([key, first.etag, first.size]) : null
      const prior = version ? cache.get(version) : undefined
      if (version && prior && !prior.loading) {
        cache.delete(version)
        cache.set(version, prior)
        prior.users++
        const notify = () => { for (const callback of current.errors) callback() }
        prior.errors.add(notify)
        current.destroy = () => {
          prior.errors.delete(notify)
          if (!--prior.users && prior.pending.size) dispose(prior)
          trim()
        }
        return prior.promise
      }
      if (version && !prior) {
        cache.set(version, current)
      }
      if (first.bytes.length === first.size) return start(current, { ...options, data: first.bytes })
      const range = new PDFDataRangeTransport(first.size, first.bytes)
      range.requestDataRange = (begin, end) => {
        const part = begin + ':' + end
        if (signal.aborted || current.pending.has(part)) return
        const request = read(reader, data, signal, begin, end).then(chunk => {
          if (chunk.size !== first.size || chunk.etag !== first.etag) throw new Error('document_changed')
          range.onDataRange(begin, chunk.bytes)
        }).catch(() => {
          if (signal.aborted) return
          for (const notify of current.errors) notify()
          dispose(current)
        }).finally(() => current.pending.delete(part))
        current.pending.set(part, request)
      }
      return start(current, { ...options, range, rangeChunkSize: DOCUMENT_CHUNK_SIZE, disableAutoFetch: true, disableStream: true })
    }
    void load().catch(error => {
      dispose(current)
      throw error
    }).finally(() => {
      current.loading = false
      if (key && openings.get(key) === current) openings.delete(key)
      trim()
    }).then(result.resolve, result.reject)
    if (key) openings.set(key, current)
    entry = current
  }
  const owned = entry
  const notify = () => onError()
  owned.users++
  owned.errors.add(notify)
  return {
    promise: owned.promise,
    release() {
      if (!owned.errors.delete(notify) || --owned.users) return
      if (key && openings.get(key) === owned) openings.delete(key)
      if (owned.loading || owned.pending.size || ![...cache.values()].includes(owned)) dispose(owned)
      trim()
    }
  }
}
