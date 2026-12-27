const vscode = require('vscode')
const crypto = require('node:crypto')

exports.activate = context => {
  const ready = require('./theme.cjs').syncTheme(context)
  context.subscriptions.push(vscode.commands.registerCommand('folioMarkdown.theme', () =>
    vscode.commands.executeCommand('workbench.action.selectTheme')))
  context.subscriptions.push(vscode.window.registerCustomEditorProvider('folio.markdown', {
    resolveCustomTextEditor(document, panel) {
      const view = panel.webview
      const resources = [context.extensionUri]
      const folder = vscode.workspace.getWorkspaceFolder(document.uri)
      if (folder) resources.push(folder.uri)
      view.options = { enableScripts: true, localResourceRoots: resources }
      const url = path => view.asWebviewUri(vscode.Uri.joinPath(context.extensionUri, path)).toString()
      const nonce = crypto.randomBytes(18).toString('hex')
      const source = () => document.getText().replace(/\r\n/g, '\n')
      let applying = false
      let sent = source()
      let serial = Promise.resolve()
      const sync = () => {
        sent = source()
        view.postMessage({ text: sent, root: folder ? view.asWebviewUri(vscode.Uri.joinPath(document.uri, '..')).toString() + '/' : '',
          readOnly: vscode.workspace.fs.isWritableFileSystem(document.uri.scheme) === false })
      }
      const subscription = vscode.workspace.onDidChangeTextDocument(event => {
        if (event.document === document && !applying && event.contentChanges.length) sync()
      })
      const messages = view.onDidReceiveMessage(message => {
        serial = serial.then(async () => {
          if (message.ready) return sync()
          if (message.save) return document.save()
          if (typeof message.text !== 'string' || message.text === source()) return
          if (sent !== source() || message.base !== sent) {
            sync()
            throw Error('Markdown changed elsewhere. Review the current document before retrying.')
          }
          const change = new vscode.WorkspaceEdit()
          change.replace(document.uri, new vscode.Range(document.positionAt(0), document.positionAt(document.getText().length)),
            document.eol === vscode.EndOfLine.CRLF ? message.text.replace(/\n/g, '\r\n') : message.text)
          applying = true
          try {
            if (!await vscode.workspace.applyEdit(change) || source() !== message.text) {
              sync()
              throw Error('Markdown edit was rejected.')
            }
            sent = message.text
          } finally { applying = false }
        }).catch(error => vscode.window.showErrorMessage(String(error)))
      })
      panel.onDidDispose(() => { subscription.dispose(); messages.dispose() })
      view.html = `<!doctype html><html><head>
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${view.cspSource} 'unsafe-inline'; img-src ${view.cspSource} data:; font-src ${view.cspSource} data:; script-src 'nonce-${nonce}'">
        <link rel="stylesheet" href="${url('document.css')}">
        <style>body {margin:0;padding:0;background:var(--vscode-editor-background);color:var(--vscode-editor-foreground)}
        .cm-editor{height:100vh;font-size:var(--vscode-editor-font-size)} .cm-content{caret-color:currentColor}
        .cm-editor .cm-activeLine{background:transparent} .cm-scroller{overflow:auto}
        .cm-editor.cm-focused{outline:none}</style></head>
        <body><script nonce="${nonce}" src="${url('document.js')}"></script></body></html>`
    }
  }, { webviewOptions: { retainContextWhenHidden: true }, supportsMultipleEditorsPerDocument: false }))
  return ready
}
