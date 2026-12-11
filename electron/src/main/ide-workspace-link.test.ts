import { createRequire } from 'node:module'
import { expect, it, vi } from 'vitest'
const { openWorkspaceLink } = createRequire(import.meta.url)('../../ide-extension/workspace-link.js')
function fixture() {
  const document = { validatePosition: vi.fn(position => position) }
  const vscode = {
    Uri: { from: vi.fn(value => value) }, Position: class { constructor(public line: number, public character: number) {} },
    Range: class { constructor(public start: unknown, public end: unknown) {} }, ViewColumn: { One: 1 },
    workspace: { openTextDocument: vi.fn(async () => document) },
    window: { showTextDocument: vi.fn(), showQuickPick: vi.fn(async () => 'nested/replay.py') }
  }
  return { vscode, document, bridge: { request: vi.fn(async () => ['nested/replay.py']) } }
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
  bridge.request.mockResolvedValue(['one/replay.py', 'two/replay.py'])
  vscode.window.showQuickPick.mockResolvedValue(undefined as never)
  await openWorkspaceLink(vscode, bridge, { path: 'replay.py' }, () => true)
  expect(vscode.window.showQuickPick).toHaveBeenCalled()
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})
it('opens images with the native image editor instead of decoding them as text', async () => {
  const { vscode, bridge } = fixture()
  bridge.request.mockResolvedValue(['/project/assets/image.png'])
  const host = { ...vscode, commands: { executeCommand: vi.fn() } }
  await openWorkspaceLink(host, bridge, { path: 'image.png' }, () => true)
  expect(host.commands.executeCommand).toHaveBeenCalledWith('vscode.open', { scheme: 'folio-remote', path: '/project/assets/image.png' }, { viewColumn: 1, preview: false })
  expect(vscode.workspace.openTextDocument).not.toHaveBeenCalled()
})
