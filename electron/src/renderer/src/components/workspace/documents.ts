import { t } from '@shared/i18n'
import { effectiveFileContentType, internalFileViewerKind, type InternalFileViewerKind } from '@shared/file-content-type'
import type { AgentFile, AgentTextFile, WorkspaceEntry, WorkspaceFile } from '@shared/types'
import type { CodeMirrorViewState } from '../CodeMirrorEditor'

export interface OpenWorkspaceFile extends WorkspaceFile {
  origin: 'workspace' | 'external' | 'artifact' | 'untitled'
  viewerKind: WorkspaceViewerKind
  artifact?: AgentFile
  displayPath?: string
  /** Relative authenticated preview path used when an absolute project entry is inside the chat cwd. */
  workspacePreviewPath?: string
  saveDirectory?: string
  draft: string
  saved: string
  dirty: boolean
  saving: boolean
  loading: boolean
  loaded: boolean
  conflicted: boolean
  lines: number
  error: string | null
  previewSize?: number
  truncated?: boolean
}

export interface PersistedTab {
  path: string
  workspacePreviewPath?: string
  artifact?: AgentFile
  external?: true
  untitled?: boolean
  name?: string
  saveDirectory?: string
  dirty?: boolean
  revision?: string
  draft?: string
  viewState?: CodeMirrorViewState
  secondaryViewState?: CodeMirrorViewState
  markdownViewMode?: MarkdownViewMode
}

export type MarkdownViewMode = 'live' | 'source'
// Workspace files add video playback and sandboxed Canvas rendering on top of
// the shared viewer kinds.
export type WorkspaceViewerKind = Exclude<InternalFileViewerKind, 'unsupported'> | 'video' | 'canvas'
export const isMediaViewer = (kind: WorkspaceViewerKind): boolean => kind === 'image' || kind === 'pdf' || kind === 'video'

export function openWorkspaceFile(file: WorkspaceFile): OpenWorkspaceFile {
  return {
    ...file,
    origin: 'workspace',
    viewerKind: workspaceFileViewerKind(file.path),
    draft: file.content,
    saved: file.content,
    dirty: false,
    saving: false,
    loading: false,
    loaded: true,
    conflicted: false,
    lines: countLines(file.content),
    error: null
  }
}

export function openExternalFile(file: WorkspaceFile, writesAvailable = false): OpenWorkspaceFile {
  const opened = openWorkspaceFile(file)
  return {
    ...opened,
    writable: writesAvailable && file.writable === true,
    scope: 'absolute',
    origin: 'external',
    viewerKind: externalViewerKind(opened.viewerKind),
    displayPath: file.path
  }
}

function externalViewerKind(kind: WorkspaceViewerKind): WorkspaceViewerKind {
  return kind === 'markdown' || kind === 'canvas' ? kind : 'text'
}

export function retainWorkspaceDraft(file: OpenWorkspaceFile): boolean {
  return file.origin !== 'untitled' || file.draft.length > 0 || file.saving
}

export function openUntitledFile(
  root: string,
  path: string,
  name: string,
  saveDirectory: string,
  draft = '',
  dirty = true
): OpenWorkspaceFile {
  return {
    root,
    path,
    name,
    content: draft,
    revision: '',
    size: utf8Bytes(draft),
    mtime_ns: 0,
    writable: true,
    origin: 'untitled',
    viewerKind: 'text',
    displayPath: name,
    saveDirectory,
    draft,
    saved: '',
    dirty,
    saving: false,
    loading: false,
    loaded: true,
    conflicted: false,
    lines: countLines(draft),
    error: null
  }
}

export function openArtifactTextFile(file: AgentFile, snapshot: AgentTextFile): OpenWorkspaceFile {
  return {
    ...loadingArtifactTextFile(file),
    name: snapshot.filename,
    revision: snapshot.revision,
    size: snapshot.size,
    displayPath: file.source_path || file.title || snapshot.filename,
    draft: snapshot.content,
    loading: false,
    loaded: true,
    lines: countLines(snapshot.content),
    previewSize: snapshot.preview_size,
    truncated: snapshot.truncated
  }
}

export function loadingArtifactTextFile(file: AgentFile): OpenWorkspaceFile {
  const viewerKind = internalFileViewerKind(file)
  return {
    root: t('editor.agentsdockArtifacts'),
    path: artifactTabPath(file),
    name: file.filename,
    content: '',
    revision: '',
    size: file.size ?? 0,
    mtime_ns: 0,
    writable: false,
    origin: 'artifact',
    viewerKind: viewerKind === 'markdown' ? 'markdown' : 'text',
    artifact: file,
    displayPath: file.source_path || file.title || file.filename,
    draft: '',
    saved: '',
    dirty: false,
    saving: false,
    loading: true,
    loaded: false,
    conflicted: false,
    lines: 1,
    error: null
  }
}

export function restoredWorkspaceFile(cwd: string, tab: PersistedTab): OpenWorkspaceFile {
  const viewerKind = workspaceFileViewerKind(tab.path)
  if (isMediaViewer(viewerKind)) {
    return {
      ...openWorkspacePreviewFile(cwd, tab.path, viewerKind),
      ...(tab.workspacePreviewPath ? { workspacePreviewPath: tab.workspacePreviewPath } : {})
    }
  }
  return restoredDraft(cwd, tab, viewerKind)
}

function restoredDraft(cwd: string, tab: PersistedTab, viewerKind: WorkspaceViewerKind): OpenWorkspaceFile {
  const hasDraft = typeof tab.draft === 'string'
  const draft = tab.draft ?? ''
  return {
    root: cwd,
    path: tab.path,
    name: fileName(tab.path),
    content: '',
    revision: tab.revision ?? '',
    size: utf8Bytes(draft),
    mtime_ns: 0,
    writable: false,
    origin: 'workspace',
    viewerKind,
    draft,
    saved: '',
    dirty: hasDraft,
    saving: false,
    loading: false,
    loaded: false,
    conflicted: false,
    lines: countLines(draft),
    error: null
  }
}

export function restoredExternalFile(tab: PersistedTab): OpenWorkspaceFile {
  return {
    ...restoredDraft('', tab, externalViewerKind(workspaceFileViewerKind(tab.path))),
    scope: 'absolute',
    origin: 'external',
    displayPath: tab.path
  }
}

export function restoredUntitledFile(cwd: string, tab: PersistedTab): OpenWorkspaceFile {
  const name = tab.name?.trim() || fileName(tab.path) || t('editor.untitled')
  return openUntitledFile(
    cwd,
    tab.path,
    name,
    tab.saveDirectory ?? '',
    tab.draft ?? '',
    tab.dirty ?? true
  )
}

export function restoredArtifactFile(file: AgentFile): OpenWorkspaceFile {
  const viewerKind = internalFileViewerKind(file)
  if (viewerKind === 'image' || viewerKind === 'pdf') return openArtifactPreviewFile(file, viewerKind)
  return {
    ...loadingArtifactTextFile(file),
    loading: false
  }
}

export function openWorkspacePreviewFile(
  root: string,
  path: string,
  viewerKind: WorkspaceViewerKind,
  entry?: WorkspaceEntry
): OpenWorkspaceFile {
  return {
    root,
    path,
    name: fileName(path),
    content: '',
    revision: entry?.revision ?? '',
    size: entry?.size ?? 0,
    mtime_ns: entry?.mtime_ns ?? 0,
    writable: false,
    origin: 'workspace',
    viewerKind,
    draft: '',
    saved: '',
    dirty: false,
    saving: false,
    loading: false,
    loaded: true,
    conflicted: false,
    lines: 0,
    error: null
  }
}

export function openArtifactPreviewFile(file: AgentFile, viewerKind: 'image' | 'pdf'): OpenWorkspaceFile {
  return {
    ...openWorkspacePreviewFile(t('editor.agentsdockArtifacts'), artifactTabPath(file), viewerKind),
    name: file.filename,
    size: file.size ?? 0,
    origin: 'artifact',
    artifact: file,
    displayPath: file.source_path || file.title || file.filename
  }
}

export function workspaceFileViewerKind(path: string): WorkspaceViewerKind {
  if (/\.canvas\.tsx$/i.test(path)) return 'canvas'
  if (effectiveFileContentType({ filename: fileName(path), content_type: null }).startsWith('video/')) return 'video'
  const kind = internalFileViewerKind({ filename: fileName(path), content_type: null })
  return kind === 'unsupported' ? 'text' : kind
}

export function fileName(path: string): string {
  return path.split('/').at(-1) || path
}

export function artifactTabPath(file: AgentFile): string {
  const name = file.filename.split(/[\\/]/).at(-1) || 'artifact'
  return `.agentsdock-artifacts/${file.id}/${name}`
}

export function countLines(content: string): number {
  return content.length === 0 ? 1 : content.split('\n').length
}

export function utf8Bytes(content: string): number {
  return new TextEncoder().encode(content).byteLength
}
