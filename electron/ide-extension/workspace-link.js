const { isWorkspaceVideo, workspaceVideoEditor } = require('./workspace-video.js')

/** Open only server-resolved workspace URIs, never a local file:// path. */
async function openWorkspaceLink(vscode, bridge, reference, isCurrent) {
  const paths = await bridge.request('file.resolve', { path: reference.path })
  if (!isCurrent()) return
  const path = paths.length === 1 ? paths[0] : await vscode.window.showQuickPick(paths, { title: 'Choose workspace file', placeHolder: reference.path })
  if (!path || !isCurrent()) return
  const uri = vscode.Uri.from({ scheme: 'folio-remote', path: path.startsWith('/') ? path : '/' + path })
  if (isWorkspaceVideo(uri.path)) {
    await vscode.commands.executeCommand('vscode.openWith', uri, workspaceVideoEditor, { viewColumn: vscode.ViewColumn.One, preview: false })
    return
  }
  if (/\.(?:png|jpe?g|gif|webp|bmp|ico|svg|avif|tiff?)$/i.test(uri.path)) {
    await vscode.commands.executeCommand('vscode.open', uri, { viewColumn: vscode.ViewColumn.One, preview: false })
    return
  }
  const document = await vscode.workspace.openTextDocument(uri)
  if (!isCurrent()) return
  const line = Number.isSafeInteger(reference.line) && reference.line > 0 ? reference.line - 1 : 0
  const column = Number.isSafeInteger(reference.column) && reference.column > 0 ? reference.column - 1 : 0
  const position = document.validatePosition(new vscode.Position(line, column))
  await vscode.window.showTextDocument(document, { viewColumn: vscode.ViewColumn.One, preview: false, selection: new vscode.Range(position, position) })
}
module.exports = { openWorkspaceLink }
