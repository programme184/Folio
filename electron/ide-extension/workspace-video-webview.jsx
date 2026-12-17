import React from 'react'
import { createRoot } from 'react-dom/client'
import { WorkspaceVideoViewer } from '@/components/WorkspaceVideoViewer'

const vscode = acquireVsCodeApi()
const root = createRoot(document.getElementById('root'))
const limit = 100 * 1024 * 1024
const chunks = []
let offset = 0
let total
let contentType
let source
let finished = false

function fail(message) {
  finished = true
  chunks.length = 0
  root.render(<p role="alert">{message}</p>)
}

window.addEventListener('message', ({ data }) => {
  if (finished || data?.offset !== offset) return
  if (data.error) { fail(data.error); return }
  try {
    const part = data.part
    const bytes = Uint8Array.from(atob(part.data), char => char.charCodeAt(0))
    if (!Number.isSafeInteger(part.total) || part.total > limit || !bytes.length
        || offset + bytes.length > part.total || (total !== undefined && total !== part.total)
        || !part.contentType.startsWith('video/') || (contentType && contentType !== part.contentType)) {
      throw new Error('The server returned an invalid video preview.')
    }
    total = part.total
    contentType = part.contentType
    chunks.push(bytes)
    offset += bytes.length
    if (offset < total) {
      vscode.postMessage({ kind: 'read', offset })
      return
    }
    finished = true
    source = URL.createObjectURL(new Blob(chunks, { type: contentType }))
    chunks.length = 0
    root.render(<WorkspaceVideoViewer source={source} label={data.label} />)
  } catch (error) { fail(error.message) }
})
window.addEventListener('pagehide', () => { if (source) URL.revokeObjectURL(source) }, { once: true })
root.render(<p role="status">Loading video…</p>)
vscode.postMessage({ kind: 'read', offset })
