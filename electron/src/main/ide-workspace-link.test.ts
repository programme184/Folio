import { createRequire } from 'node:module'
import { expect, it, vi } from 'vitest'
const { openWorkspaceLink } = createRequire(import.meta.url)('../../ide-extension/workspace-link.js')
function fixture() {
  const document = { validatePosition: vi.fn(position => position) }
  const vscode = {
    Uri: { from: vi.fn(value => value) }, Position: class { constructor(public line: number, public character: number) {} },
    Range: class { constructor(public start: unknown, public end: unknown) {} }, ViewColumn: { One: 1 },
    workspace: { openTextDocument: vi.fn(async () => document) },
    window: { showTextDocument: vi.fn(), showQuickPick: vi.fn(async (entries: unknown[], _options: unknown) => entries[0]) }
  }
  const entries: { path: string; kind: string; incomplete?: boolean }[] = [{ path: 'nested/replay.py', kind: 'file' }]
  return { vscode, document, bridge: { request: vi.fn(async () => entries) } }
}
it('opens a server-resolved remote URI in the first editor group at the requested position', async () => {
  const { vscode, bridge } = fixture()
  await openWorkspaceLink(vscode, bridge, { path: 'replay.py', line: 42, column: 7 }, () => true)
  expect(bridge.request).toHaveBeenCalledWith('file.resolve', { path: 'replay.py' })
  expect(vscode.workspace.openTextDocument).toHaveBeenCalledWith({ scheme: 'folio-remote', path: '/nested/replay.py' })
  expect(vscode.window.showTextDocument).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ viewColumn: 1, preview: false, selection: expect.objectContaining({ start: expect.objectContaining({ line: 41, character: 6 }) }) }))
})
it('does not open a late response after switching chat', async () => {
  const { vscode, bridge } = fixture()
  await openWorkspaceLink(vscode, bridge, { path: 'replay.py' }, () => false)
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})
it('asks for a choice for duplicate filenames and respects cancellation', async () => {
  const { vscode, bridge } = fixture()
  bridge.request.mockResolvedValue([{ path: 'one/replay.py', kind: 'file' }, { path: 'two/replay.py', kind: 'file' }])
  vscode.window.showQuickPick.mockResolvedValue(undefined)
  await openWorkspaceLink(vscode, bridge, { path: 'replay.py' }, () => true)
  expect(vscode.window.showQuickPick).toHaveBeenCalled()
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})
it('opens a single exact match from a partial search without a picker', async () => {
  const { vscode, bridge } = fixture()
  const entry = { path: '/project/nested/replay.py', kind: 'file', incomplete: true }
  bridge.request.mockResolvedValue([entry])
  await openWorkspaceLink(vscode, bridge, { path: 'replay.py' }, () => true)
  expect(vscode.window.showQuickPick).not.toHaveBeenCalled()
  expect(vscode.workspace.openTextDocument).toHaveBeenCalledWith({ scheme: 'folio-remote', path: entry.path })
})
it('opens images with the native image editor instead of decoding them as text', async () => {
  const { vscode, bridge } = fixture()
  bridge.request.mockResolvedValue([{ path: '/project/assets/image.png', kind: 'file' }])
  const host = { ...vscode, commands: { executeCommand: vi.fn() } }
  await openWorkspaceLink(host, bridge, { path: 'image.png' }, () => true)
  expect(host.commands.executeCommand).toHaveBeenCalledWith('vscode.open', { scheme: 'folio-remote', path: '/project/assets/image.png' }, { viewColumn: 1, preview: false })
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})

it('reveals folders in Explorer without opening a text editor', async () => {
  const { vscode, bridge } = fixture()
  bridge.request.mockResolvedValue([{ path: '/project/report assets', kind: 'directory' }])
  const host = { ...vscode, commands: { executeCommand: vi.fn() } }
  await openWorkspaceLink(host, bridge, { path: 'report assets/' }, () => true)
  expect(host.commands.executeCommand).toHaveBeenCalledWith('revealInExplorer', {
    scheme: 'folio-remote', path: '/project/report assets'
  })
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})
