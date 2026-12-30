import type { WorkspaceProfileScope } from './types'

export type DocumentSource = RemoteDocumentSource | { kind: 'shelf'; root: string; path: string }

export interface RemoteDocumentSource {
  scope: WorkspaceProfileScope
  sessionId: string
  kind: 'workspace' | 'artifact'
  path: string
}

export interface DocumentChunk {
  bytes: Uint8Array
  size: number
  etag: string | null
}

export const DOCUMENT_CHUNK_SIZE = 256 * 1024
export interface DocumentReader {
  read(source: DocumentSource, id: string, start: number, end: number): Promise<DocumentChunk>
  cancel(id: string): Promise<void>
}
