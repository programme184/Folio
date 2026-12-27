// Remote language servers index the real project; Code OSS owns navigation UI.
const { randomUUID } = require('node:crypto')

function remotePath(root, uri) {
  try {
    const base = new URL(root), target = new URL(uri)
    if (base.protocol !== 'file:' || target.protocol !== 'file:' || base.host !== target.host || target.search || target.hash) return null
    const parts = value => value.pathname.split('/').filter(Boolean).map(decodeURIComponent)
    const a = parts(base), b = parts(target)
    if (/^[a-z]:$/i.test(a[0]) && /^[a-z]:$/i.test(b[0])) {
      a[0] = a[0].toUpperCase()
      b[0] = b[0].toUpperCase()
    }
    if (b.some(p => /[\\/\0]/.test(p) || p === '.' || p === '..') || b.length <= a.length || !a.every((p, i) => p === b[i])) return null
    return b.slice(a.length).join('/')
  } catch { return null }
}

class NavigationClient {
  constructor(bridge, language) {
    this.bridge = bridge
    this.language = language
    this.id = randomUUID()
    this.next = 1
    this.pending = new Map()
    this.queue = Promise.resolve()
    this.disposed = false
    this.onEvent = event => {
      if (event.connectionId !== this.id) return
      if (event.type !== 'message') { this.dispose(); return }
      const message = JSON.parse(event.message)
      if (message.method && message.id !== undefined) {
        const result = message.method === 'workspace/configuration' ? (message.params?.items || []).map(() => ({})) : null
        void this.send({ jsonrpc: '2.0', id: message.id, result }).catch(() => {})
      } else if (message.id !== undefined) {
        const task = this.pending.get(message.id)
        if (task) { this.pending.delete(message.id); clearTimeout(task.timer); message.error ? task.reject(new Error(message.error.message)) : task.resolve(message.result) }
      }
    }
    bridge.on('intelligence', this.onEvent)
    this.ready = this.initialize()
  }
  send(message) {
    if (this.disposed) return Promise.reject(new Error('Code navigation disconnected. Try again.'))
    return this.bridge.request('intelligence.send', { connectionId: this.id, message: JSON.stringify(message) })
  }
  request(method, params, token) {
    const id = this.next++
    return new Promise((resolve, reject) => {
      const finish = (error, result) => { cancellation?.dispose(); error ? reject(error) : resolve(result) }
      let cancellation
      const timer = setTimeout(() => { this.pending.delete(id); finish(new Error('Code navigation timed out. Try again.')) }, 20000)
      this.pending.set(id, { resolve: value => finish(null, value), reject: error => finish(error), timer })
      const cancel = () => {
        const task = this.pending.get(id)
        if (!task) return
        this.pending.delete(id); clearTimeout(timer)
        void this.send({ jsonrpc: '2.0', method: '$/cancelRequest', params: { id } }).catch(() => {})
        finish(null, null)
      }
      cancellation = token?.onCancellationRequested(cancel)
      void this.send({ jsonrpc: '2.0', id, method, params }).catch(error => {
        const task = this.pending.get(id)
        if (task) { this.pending.delete(id); clearTimeout(timer); task.reject(error) }
      })
      if (token?.isCancellationRequested) cancel()
    })
  }
  async initialize() {
    const status = await this.bridge.request('intelligence.status')
    if (this.disposed) throw new Error('Code navigation closed.')
    const language = status.languages.find(item => item.id === this.language)
    if (!language?.available) throw new Error(language?.install_hint || language?.message || 'Language server unavailable on this server.')
    this.root = status.root_uri
    await this.bridge.request('intelligence.connect', { connectionId: this.id, language: this.language })
    await this.request('initialize', { processId: null, rootUri: this.root, capabilities: {}, workspaceFolders: [{ uri: this.root, name: 'Folio project' }] })
    await this.send({ jsonrpc: '2.0', method: 'initialized', params: {} })
  }
  definition(document, position, token) {
    const result = this.queue.then(() => this.findDefinition(document, position, token))
    this.queue = result.catch(() => {})
    return result
  }
  async findDefinition(document, position, token) {
    await this.ready
    if (token.isCancellationRequested) return []
    const rootPath = decodeURIComponent(new URL(this.root).pathname).replace(/\/$/, '')
    const sourcePath = document.uri.path
    const path = (sourcePath.startsWith(rootPath + '/') ? sourcePath.slice(rootPath.length + 1) : sourcePath.replace(/^\//, ''))
    if (!path || path.split('/').some(p => !p || p === '.' || p === '..')) return []
    const uri = this.root.replace(/\/$/, '') + '/' + path.split('/').map(encodeURIComponent).join('/')
    // Snapshot unsaved text immediately before the request, without per-key traffic.
    await this.send({ jsonrpc: '2.0', method: 'textDocument/didOpen', params: { textDocument: { uri, languageId: document.languageId, version: document.version, text: document.getText() } } })
    try {
      return await this.request('textDocument/definition', { textDocument: { uri }, position: { line: position.line, character: position.character } }, token)
    } finally {
      await this.send({ jsonrpc: '2.0', method: 'textDocument/didClose', params: { textDocument: { uri } } }).catch(() => {})
    }
  }
  dispose() {
    if (this.disposed) return
    this.disposed = true
    this.bridge.removeListener('intelligence', this.onEvent)
    for (const task of this.pending.values()) { clearTimeout(task.timer); task.reject(new Error('Code navigation disconnected. Try again.')) }
    this.pending.clear()
    void this.bridge.request('intelligence.disconnect', { connectionId: this.id }).catch(() => {})
  }
}

function registerCodeNavigation(vscode, bridge, allowWorkspaceExecution) {
  const clients = new Map()
  const disconnected = () => { for (const client of clients.values()) client.dispose(); clients.clear() }
  bridge.on('disconnected', disconnected)
  const provider = vscode.languages.registerDefinitionProvider(
    ['python', 'typescript', 'typescriptreact', 'javascript', 'javascriptreact'].map(language => ({ scheme: 'folio-remote', language })), {
      async provideDefinition(document, position, token) {
        if (token.isCancellationRequested || !allowWorkspaceExecution()) return []
        const language = document.languageId === 'python' ? 'python' : 'typescript'
        let client = clients.get(language)
        if (!client || client.disposed) { client = new NavigationClient(bridge, language); clients.set(language, client) }
        try {
          const result = await client.definition(document, position, token)
          if (token.isCancellationRequested || client.disposed) return []
          return (Array.isArray(result) ? result : result ? [result] : []).flatMap(item => {
            const path = remotePath(client.root, item.targetUri || item.uri)
            const range = item.targetSelectionRange || item.range
            if (!path || !range || ![range.start, range.end].every(p => Number.isSafeInteger(p?.line) && p.line >= 0 && Number.isSafeInteger(p?.character) && p.character >= 0)) return []
            return [new vscode.Location(vscode.Uri.from({ scheme: 'folio-remote', path: decodeURIComponent(new URL(client.root).pathname).replace(/\/$/, '') + '/' + path }), new vscode.Range(range.start.line, range.start.character, range.end.line, range.end.character))]
          })
        } catch (error) {
          client.dispose(); clients.delete(language)
          if (!token.isCancellationRequested) vscode.window.showErrorMessage(`Folio code navigation: ${error.message}`)
          return []
        }
      }
    })
  return { dispose() { provider.dispose(); disconnected(); bridge.removeListener('disconnected', disconnected) } }
}
module.exports = { registerCodeNavigation, remotePath, NavigationClient }
