const { randomUUID } = require('node:crypto')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')

const workspaceVideoEditor = 'folio.workspaceVideo'
const isWorkspaceVideo = path => /\.(?:mp4|m4v|mov|webm)$/i.test(path)

function registerWorkspaceVideo(vscode, bridge, workspacePath) {
  return vscode.window.registerCustomEditorProvider(workspaceVideoEditor, {
    openCustomDocument(uri) {
      if (uri.scheme !== 'folio-remote' || uri.authority || !isWorkspaceVideo(uri.path)) {
        throw new Error('Choose a video from the Folio workspace.')
      }
      return { uri, dispose() {} }
    },
    resolveCustomEditor(document, panel) {
      const path = workspacePath(document.uri)
      const label = document.uri.path.split('/').pop()
      const nonce = randomUUID()
      const script = readFileSync(join(__dirname, 'workspace-video.bundle.js'), 'utf8')
      panel.webview.options = { enableScripts: true, localResourceRoots: [] }
      const messages = panel.webview.onDidReceiveMessage(async message => {
        if (message?.kind !== 'read' || !Number.isSafeInteger(message.offset)) return
        const { offset } = message
        try {
          const part = await bridge.request('workspace.video', { path, offset })
          await panel.webview.postMessage({ offset, part, label })
        } catch (error) {
          await panel.webview.postMessage({ offset, error: error.message })
        }
      })
      panel.onDidDispose(() => messages.dispose())
      panel.webview.html = `<!doctype html><html><head><meta charset="UTF-8">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; media-src blob:; script-src 'nonce-${nonce}'">
        <style>body { margin: 0; padding: 0; } .workspace-editor-image-viewer { min-height: 100vh; display: grid; place-items: center; }
          video { max-width: 100%; max-height: 100vh; } p { padding: 1rem; }</style>
        </head><body><div id="root"></div><script nonce="${nonce}">${script}</script></body></html>`
    }
  })
}

module.exports = { isWorkspaceVideo, registerWorkspaceVideo, workspaceVideoEditor }
