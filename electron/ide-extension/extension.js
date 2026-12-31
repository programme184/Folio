const { registerCodeNavigation } = require('./code-navigation.js')
const { createWorkspaceTrustGate } = require('./workspace-trust.js')
const { openWorkspaceLink } = require('./workspace-link.js')
const { registerWorkspaceVideo } = require('./workspace-video.js')
const { openChatTab, closeChatTab } = require('./chat-tabs.js')
const vscode = require('vscode')
const net = require('node:net')
const { randomUUID } = require('node:crypto')
const { EventEmitter } = require('node:events')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')
const reviewActions = new Map()

class FolioBridge extends EventEmitter {
  constructor(address, secret) {
    super()
    this.address = address
    this.secret = secret
    this.nextId = 1
    this.pending = new Map()
    this.buffer = ''
    this.socket = null
  }
  async connect() {
    this.socket = net.createConnection(this.address)
    await new Promise((resolve, reject) => {
      this.socket.once('connect', resolve)
      this.socket.once('error', reject)
    })
    this.socket.on('data', chunk => {
      this.buffer += chunk.toString('utf8')
      if (this.buffer.length > 144000000) { this.socket.destroy(); return }
      for (let index = this.buffer.indexOf('\n'); index >= 0; index = this.buffer.indexOf('\n')) {
        const line = this.buffer.slice(0, index)
        this.buffer = this.buffer.slice(index + 1)
        let message
        try { message = JSON.parse(line) } catch { this.socket.destroy(); return }
        if (message.event) { this.emit(message.event, message.data); continue }
        const pending = this.pending.get(message.id)
        if (!pending) continue
        this.pending.delete(message.id)
        if (message.ok) pending.resolve(message.result)
        else pending.reject(new Error(message.error || 'Folio bridge request failed.'))
      }
    })
    this.socket.on('close', () => {
      for (const pending of this.pending.values()) pending.reject(new Error('Folio disconnected. Reopen this IDE window from Folio.'))
      this.pending.clear()
      this.emit('disconnected')
    })
    await this.request('hello', {}, this.secret)
  }
  request(op, data = {}, secret) {
    if (!this.socket || this.socket.destroyed) return Promise.reject(new Error('Folio bridge is disconnected.'))
    const id = this.nextId++
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.socket.write(`${JSON.stringify({ id, op, data, ...(secret ? { secret } : {}) })}\n`)
    })
  }
  dispose() { this.socket?.destroy() }
}

const reviewDocuments = new Map()

const fileType = kind => kind === 'directory' ? vscode.FileType.Directory : vscode.FileType.File
// VS Code uses a leading slash for drive paths in hierarchical URIs.
const uriPath = value => value.replace(/\\/g, '/').replace(/^\/?([a-z]):\//i, (_, drive) => '/' + drive.toUpperCase() + ':/')
let workspaceDirectories = []
let chatDirectory = ''
const workspacePath = uri => {
  const path = uriPath(uri.path)
  if (workspaceDirectories.some(root => path === root || path.startsWith(root.replace(/\/$/, '') + '/'))) return path
  if (/^\/[A-Z]:\//.test(path)) throw vscode.FileSystemError.NoPermissions(uri)
  return chatDirectory.replace(/\/$/, '') + path
}

class FolioFileSystem {
  constructor(bridge) {
    this.bridge = bridge
    this.revisions = new Map()
    this.changes = new vscode.EventEmitter()
    this.onDidChangeFile = this.changes.event
    bridge.on('timelineEvent', event => {
      if (event?.type === 'turn_finished' || event?.type === 'turn_stopped') this.refreshWorkspace()
    })
  }
  refreshWorkspace() {
    const uris = new Map(workspaceDirectories.map(path => [path, vscode.Uri.from({ scheme: 'folio-remote', path })]))
    // Code OSS resolves open text models by their file URI. A Changed event
    // on the root refreshes Explorer but does not invalidate those models.
    for (const document of vscode.workspace.textDocuments) {
      const { uri } = document
      if (uri.scheme !== 'folio-remote' || uri.authority || document.isDirty) continue
      if (workspaceDirectories.some(root => uri.path.startsWith(root.replace(/\/$/, '') + '/'))) {
        uris.set(uri.path, uri)
      }
    }
    this.changes.fire([...uris.values()].map(uri => ({ type: vscode.FileChangeType.Changed, uri })))
  }
  async entries(path) {
    let offset = 0
    const entries = []
    for (;;) {
      const page = await this.bridge.request('entries', { path, offset })
      entries.push(...page.entries)
      if (!page.has_more) return entries
      if (page.entries.length === 0) throw new Error('The server returned an empty workspace page.')
      offset += page.entries.length
    }
  }
  async entry(uri) {
    const path = workspacePath(uri)
    if (!path || vscode.workspace.workspaceFolders?.some(folder => folder.uri.path === path)) return { kind: 'directory', size: 0, mtime_ns: 0 }
    const parts = path.split('/')
    const name = parts.pop()
    const parent = parts.join('/').replace(/^\/[A-Z]:$/, '$&/')
    let entries
    try { entries = await this.entries(parent || '/') }
    catch (error) {
      if (/not found|does not exist|404|enoent/i.test(String(error))) throw vscode.FileSystemError.FileNotFound(uri)
      throw error
    }
    const entry = entries.find(item => item.name === name) ||
      (/^\/[A-Z]:\//.test(path) && entries.find(item => item.name.toLowerCase() === name.toLowerCase()))
    if (!entry) throw vscode.FileSystemError.FileNotFound(uri)
    return entry
  }
  async stat(uri) {
    const entry = await this.entry(uri)
    return { type: fileType(entry.kind), ctime: 0, mtime: Math.floor((entry.mtime_ns || 0) / 1000000), size: entry.size || 0 }
  }
  async readDirectory(uri) { return (await this.entries(workspacePath(uri))).map(entry => [entry.name, fileType(entry.kind)]) }
  async readFile(uri) {
    if (/\.(?:png|jpe?g|gif|webp|bmp|ico|svg|avif|tiff?)$/i.test(uri.path)) {
      const image = await this.bridge.request('image', { path: workspacePath(uri) })
      return Buffer.from(image.data, 'base64')
    }
    const file = await this.bridge.request('file', { path: workspacePath(uri) })
    this.revisions.set(workspacePath(uri), file.revision)
    return Buffer.from(file.content, 'utf8')
  }
  async writeFile(uri, content, options) {
    const path = workspacePath(uri)
    let revision = this.revisions.get(path)
    if (!revision) {
      try {
        const file = await this.bridge.request('file', { path })
        if (!options.overwrite) throw vscode.FileSystemError.FileExists(uri)
        revision = file.revision
      } catch (error) {
        if (!options.create || !/not found|does not exist|404/i.test(String(error))) throw error
        const created = await this.bridge.request('create', { path, kind: 'file' })
        revision = created.file?.revision || created.entry?.revision
      }
    }
    if (!revision) throw new Error('The server did not provide a file revision.')
    let text
    try { text = new TextDecoder('utf-8', { fatal: true }).decode(content) }
    catch { throw vscode.FileSystemError.Unavailable('This server can only write UTF-8 text files.') }
    const file = await this.bridge.request('write', { path, content: text, revision })
    this.revisions.set(path, file.revision)
    this.changes.fire([{ type: vscode.FileChangeType.Changed, uri }])
  }
  async createDirectory(uri) {
    await this.bridge.request('create', { path: workspacePath(uri), kind: 'directory' })
    this.changes.fire([{ type: vscode.FileChangeType.Created, uri }])
  }
  async delete(uri, options) {
    const entry = await this.entry(uri)
    await this.bridge.request('delete', { path: workspacePath(uri), revision: entry.revision, recursive: options.recursive })
    this.revisions.delete(workspacePath(uri))
    this.changes.fire([{ type: vscode.FileChangeType.Deleted, uri }])
  }
  async rename(oldUri, newUri, options) {
    const entry = await this.entry(oldUri)
    if (!options.overwrite) {
      try { await this.entry(newUri); throw vscode.FileSystemError.FileExists(newUri) }
      catch (error) { if (!(error instanceof vscode.FileSystemError && error.code === 'FileNotFound')) throw error }
    }
    const path = workspacePath(oldUri)
    const destination = workspacePath(newUri)
    const parent = value => value.slice(0, value.lastIndexOf('/'))
    if (parent(path) === parent(destination)) {
      await this.bridge.request('rename', { path, name: destination.split('/').pop(), revision: entry.revision })
    } else {
      await this.bridge.request('move', { path, destination, revision: entry.revision })
    }
    for (const cached of this.revisions.keys()) {
      if (cached === path || cached.startsWith(path + '/')) this.revisions.delete(cached)
    }
    this.changes.fire([{ type: vscode.FileChangeType.Deleted, uri: oldUri }, { type: vscode.FileChangeType.Created, uri: newUri }])
  }
  watch() { return { dispose() {} } }
}

class AgentView {
  constructor(bridge, context, workspaceState) {
    this.bridge = bridge
    this.context = context
    this.session = context.session
    this.sessions = context.sessions || [context.session]
    this.workspaceState = workspaceState
    const savedTabs = workspaceState?.get('folio.chatTabs', [])
    this.tabIds = (Array.isArray(savedTabs) ? savedTabs : []).filter(id => this.sessions.some(session => session.id === id && !session.archived))
    this.tabIds = openChatTab(this.tabIds, this.session.id)
    this.savedActiveTab = workspaceState?.get('folio.activeChatTab', this.session.id)
    this.routeTargets = context.routeTargets || []
    this.capabilities = context.capabilities || {}
    this.pins = []
    this.events = new Map()
    this.files = new Map()
    this.hasMore = false
    this.selection = 0
    bridge.on('timelineEvent', event => {
      if (event.session_id !== this.session.id) return
      this.merge([event], undefined, [], { live: true })
    })
    bridge.on('timeline', snapshot => {
      this.mergeSnapshot(snapshot)
    })
    bridge.on('files.changed', ({ sessionId, files }) => {
      if (sessionId !== this.session.id) return
      // A timeline refresh also fetches files and can emit this notification again.
      this.merge([], undefined, files)
    })
    bridge.on('sessions', sessions => { this.sessions = sessions; this.publishList() })
    bridge.on('renderer.event', data => this.view?.webview.postMessage({ kind: 'renderer.event', ...data }))
    bridge.on('composer.runtime', data => { if (data.sessionId === this.session.id) this.view?.webview.postMessage({ kind: 'composer.runtime', ...data }) })
    bridge.on('routeTargets', targets => { this.routeTargets = targets; this.publish({ routeTargets: targets }) })
    bridge.on('session', session => {
      if (session.id !== this.session.id) return
      this.session = session
      this.publishList()
      this.publish()
    })
    bridge.on('connection', connected => this.view?.webview.postMessage({ kind: 'connection', connected }))
    bridge.on('disconnected', () => this.view?.webview.postMessage({ kind: 'connection', connected: false }))
  }
  mergeSnapshot(snapshot) {
    if (snapshot.session?.id !== this.session.id) return
    this.merge(snapshot.events || [], snapshot.hasMoreEvents, snapshot.files || [], { queuedTurns: snapshot.queuedTurns })
  }
  merge(events, hasMore, files = [], state = {}) {
    for (const event of events) this.events.set(event.id || String(event.seq), event)
    for (const file of files) this.files.set(file.id, file)
    if (typeof hasMore === 'boolean') this.hasMore = hasMore
    this.publish({ events, files, hasMore, ...state })
  }
  publishTabs() {
    const available = new Map(this.sessions.filter(session => !session.archived).map(session => [session.id, session]))
    if (!available.has(this.session.id)) available.set(this.session.id, this.session)
    this.tabIds = openChatTab(this.tabIds.filter(id => available.has(id)), this.session.id)
    const message = { kind: 'tabs', selectedId: this.session.id, tabs: this.tabIds.map(id => ({ id, title: available.get(id).title })) }
    const signature = JSON.stringify(message)
    if (signature === this.lastTabSignature) return
    this.lastTabSignature = signature
    this.view?.webview.postMessage(message)
    void this.workspaceState?.update('folio.chatTabs', this.tabIds).catch(error => console.error('Could not persist Folio chat tabs', error))
    void this.workspaceState?.update('folio.activeChatTab', this.session.id).catch(error => console.error('Could not persist the active Folio tab', error))
  }
  async restoreActiveTab() {
    if (typeof this.savedActiveTab === 'string' && this.tabIds.includes(this.savedActiveTab) && this.savedActiveTab !== this.session.id) await this.select(this.savedActiveTab)
  }
  async closeTab(id) {
    const next = closeChatTab(this.tabIds, this.session.id, id)
    if (next.activeId !== this.session.id) await this.select(next.activeId)
    this.tabIds = next.ids
    this.publishTabs()
  }
  publish(update = {}) {
    this.view?.webview.postMessage({ kind: 'events', session: this.session, capabilities: this.capabilities, pins: this.pins, ...update })
    this.publishTabs()
  }
  publishList() {
    if (this.listView) {
      const message = { kind: 'sessions', sessions: this.sessions, selectedId: this.session.id }
      const signature = JSON.stringify(message)
      if (this.lastListSignature !== signature) {
        this.lastListSignature = signature
        this.listView.webview.postMessage(message)
      }
    }
    this.publishTabs()
  }
  publishCopiedSelection() {
    this.view?.webview.postMessage({ kind: 'workspace.copiedSelection', selection: this.copiedSelection ?? null })
  }
  async refreshList() { this.sessions = await this.bridge.request('sessions'); this.publishList() }
  async flushDraft() {
    if (!this.viewReady || !this.view) return
    if (this.draftFlush) return this.draftFlush.promise
    const requestId = randomUUID(), sessionId = this.session.id
    const promise = new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.draftFlush = null; reject(new Error('Could not save the current draft. Try switching again.')) }, 15000)
      this.draftFlush = { requestId, sessionId, finish: error => { clearTimeout(timer); this.draftFlush = null; error ? reject(new Error(error)) : resolve() } }
      this.view.webview.postMessage({ kind: 'draft.flush', requestId, sessionId })
    })
    this.draftFlush.promise = promise
    await promise
  }
  createChat() {
    if (this.creatingChat) return this.creatingChat
    this.creatingChat = (async () => {
      const created = await this.bridge.request('session.create')
      await this.refreshList()
      await this.select(created.id)
      this.view?.show(false)
      await vscode.commands.executeCommand('folio.chat.focus')
      return created
    })().finally(() => { this.creatingChat = null })
    return this.creatingChat
  }
  async select(sessionId) {
    if (sessionId === this.session.id) return
    const selection = ++this.selection
    await this.flushDraft()
    if (selection !== this.selection) return
    const session = await this.bridge.request('select', { sessionId })
    if (selection !== this.selection) return
    this.session = session
    this.tabIds = openChatTab(this.tabIds, session.id)
    this.events.clear()
    this.files.clear()
    this.pins = []
    this.hasMore = false
    this.publishList()
    this.publish({ routeTargets: this.routeTargets, hasMore: false })
    await this.refresh()
    await this.refreshPins()
  }
  async refreshPins() {
    const sessionId = this.session.id
    const pins = await this.bridge.request('pins.list')
    if (sessionId === this.session.id) { this.pins = pins; this.publish() }
  }
  async refresh() {
    const sessionId = this.session.id
    const selection = this.selection
    const snapshot = await this.bridge.request('timeline')
    if (this.session.id === sessionId && this.selection === selection) this.mergeSnapshot(snapshot)
  }
  async older() {
    const before = Math.min(...[...this.events.values()].map(event => event.seq).filter(Number.isSafeInteger))
    if (!Number.isFinite(before)) return
    const page = await this.bridge.request('older', { before })
    if (page.sessionId === this.session.id) this.merge(page.events || [], page.has_more, page.files || [])
  }
  resolveChatsView(view) {
    this.listView = view
    view.webview.options = { enableScripts: true }
    view.webview.html = chatsHtml(this.context.session.folder?.trim() || 'General')
    view.webview.onDidReceiveMessage(async message => {
      try {
        if (message?.kind === 'ready') { this.lastListSignature = null; this.publishList() }
        if (message?.kind === 'refresh') await this.refreshList()
        if (message?.kind === 'select' && typeof message.sessionId === 'string') await this.select(message.sessionId)
        if (message?.kind === 'create') await this.createChat()
        if (message?.kind === 'fork') {
          const created = await this.bridge.request('session.fork', { sessionId: message.sessionId })
          await this.refreshList()
          await this.select(created.id)
        }
        if (message?.kind === 'update' || message?.kind === 'delete' || message?.kind === 'read') {
          const priorId = this.session.id
          await this.bridge.request(`session.${message.kind}`, { sessionId: message.sessionId, field: message.field, value: message.value, unread: message.unread })
          await this.refreshList()
          if (message.sessionId === priorId && (message.kind === 'delete' || message.field === 'archived')) {
            const next = this.sessions.find(item => item.id !== priorId && !item.archived)
            if (next) await this.select(next.id)
          }
          this.publishList()
        }
      } catch (error) { view.webview.postMessage({ kind: 'error', error: String(error) }) }
    })
  }
  resolveWebviewView(view) {
    this.view = view
    view.onDidDispose(() => { if (this.view === view) { this.viewReady = false; this.view = null; this.draftFlush?.finish('The chat view was closed.') } })
    this.lastTabSignature = null
    view.webview.options = { enableScripts: true }
    view.webview.html = agentHtml()
    view.webview.onDidReceiveMessage(async message => {
      if (message?.kind === 'draft.flushed') {
        if (this.draftFlush?.requestId === message.requestId && this.draftFlush.sessionId === message.sessionId) this.draftFlush.finish(message.error)
        return
      }
      const requestSessionId = this.session.id
      try {
        if (message?.kind === 'rpc' && typeof message.requestId === 'string') {
          if (message.sessionId !== this.session.id) throw new Error('The selected chat changed.')
          const allowed = new Set(['renderer.api', 'send', 'revise', 'stop', 'timeline', 'older', 'pins.list', 'media.save', 'media.read', 'review.summary', 'entries'])
          try {
            if (message.op === 'confirm') {
              if (typeof message.data?.message !== 'string' || message.data.message.length > 10000) throw new Error('Invalid confirmation.')
              const accept = { title: 'Continue' }
              const answer = await vscode.window.showWarningMessage(message.data.message, { modal: true }, accept)
              view.webview.postMessage({ kind: 'rpc.response', requestId: message.requestId, sessionId: requestSessionId, result: answer === accept && this.session.id === requestSessionId })
              return
            }
            if (message.op === 'workspace.drop') {
              const uris = message.data?.uris
              if (!Array.isArray(uris) || uris.length > 100) throw new Error('Drop at most 100 workspace items.')
              const result = []
              for (const raw of uris) {
                const uri = vscode.Uri.parse(raw)
                if (uri.scheme !== 'folio-remote' || uri.authority || /(^|\/)\.\.(\/|$)/.test(uri.path)) throw new Error('Drop files from this Folio workspace.')
                const stat = await vscode.workspace.fs.stat(uri)
                result.push({ path: workspacePath(uri) || '.', kind: stat.type & vscode.FileType.Directory ? 'directory' : 'file' })
              }
              view.webview.postMessage({ kind: 'rpc.response', requestId: message.requestId, sessionId: requestSessionId, result })
              return
            }
            if (!allowed.has(message.op)) throw new Error('Unsupported IDE transport operation.')
            const result = await this.bridge.request(message.op, { ...message.data, sessionId: requestSessionId })
            view.webview.postMessage({ kind: 'rpc.response', requestId: message.requestId, sessionId: requestSessionId, result })
          } catch (error) { view.webview.postMessage({ kind: 'rpc.response', requestId: message.requestId, sessionId: requestSessionId, error: String(error) }) }
          return
        }
        if ((message?.kind === 'media.read' || message?.kind === 'media.save') && typeof message.fileId === 'string' && typeof message.requestId === 'string') {
          const sessionId = this.session.id
          try {
            const result = await this.bridge.request(message.kind, { fileId: message.fileId, offset: message.offset, sessionId })
            if (this.session.id === sessionId) view.webview.postMessage({ kind: 'media.response', requestId: message.requestId, sessionId, result })
          } catch (error) {
            if (this.session.id === sessionId) view.webview.postMessage({ kind: 'media.response', requestId: message.requestId, sessionId, error: String(error) })
          }
          return
        }
        if (message?.kind === 'selectChat' && typeof message.sessionId === 'string') { await this.select(message.sessionId); return }
        if (message?.kind === 'closeChatTab' && typeof message.sessionId === 'string') { await this.closeTab(message.sessionId); return }
        if (message?.kind === 'ready') {
          this.publishCopiedSelection()
          this.viewReady = true
          this.lastTabSignature = null
          this.publish({ events: [...this.events.values()], files: [...this.files.values()], routeTargets: this.routeTargets, hasMore: this.hasMore })
          await this.refresh()
          await this.refreshPins()
        }
        if (message?.kind === 'refresh') { await this.refresh(); await this.refreshPins() }
        if (message?.kind === 'older') await this.older()
        if (message?.kind === 'terminal') await vscode.commands.executeCommand('folio.openTerminal')
        if (message?.kind === 'file.open' && typeof message.reference?.path === 'string') {
          if (message.sessionId !== requestSessionId) return
          await openWorkspaceLink(vscode, this.bridge, message.reference, () => requestSessionId === this.session.id)
          return
        }
        if (message?.kind === 'openExternal' && typeof message.url === 'string' && /^(https?:|mailto:)/i.test(message.url)) await vscode.env.openExternal(vscode.Uri.parse(message.url))
        if (message?.kind === 'review.open') {
          if (message.sessionId !== this.session.id) return
          const reviews = await this.bridge.request('review.preview', { runId: message.runId, path: message.path, observed: message.observed })
          if (!reviews.length) throw new Error('No recorded diff is available for this file in the selected turn.')
          for (const review of reviews) {
            if (requestSessionId !== this.session.id) return
            const before = vscode.Uri.from({ scheme: 'folio-review', path: `/${review.id}/before/${review.path}` })
            const after = vscode.Uri.from({ scheme: 'folio-review', path: `/${review.id}/after/${review.path}` })
            reviewDocuments.set(before.toString(), review.before)
            reviewDocuments.set(after.toString(), review.after)
            reviewActions.set(review.id, { sessionId: requestSessionId, reviewable: review.reviewable })
            const title = message.observed ? 'Workspace changes' : 'Agent changes'
            await vscode.commands.executeCommand('vscode.diff', before, after, `${review.path} — ${title}`, { preview: false, viewColumn: vscode.ViewColumn.One })
          }
          return
        }
        if (message?.kind === 'efforts') { const efforts = await this.bridge.request('efforts'); if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'efforts', sessionId: requestSessionId, efforts }); return }
        if (message?.kind === 'effort.select') { await this.bridge.request('effort.select', { effort: message.effort }); return }
        if (message?.kind === 'composer.runtime') {
          try {
            const runtime = await this.bridge.request('composer.runtime', { refresh: message.refresh === true })
            if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'composer.runtime', sessionId: requestSessionId, runtime })
          } catch (error) {
            if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'composer.runtime', sessionId: requestSessionId, error: String(error) })
          }
          return
        }
        if (message?.kind === 'models') { const models = await this.bridge.request('models'); if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'models', sessionId: requestSessionId, models }); return }
        if (message?.kind === 'model.select' && typeof message.model === 'string') { const session = await this.bridge.request('model.select', { model: message.model }); if (requestSessionId === this.session.id) { this.session = session; this.publish(); const efforts = await this.bridge.request('efforts'); if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'efforts', sessionId: requestSessionId, efforts }) } return }
        if (message?.kind === 'files.search' && typeof message.query === 'string') {
          const raw = message.query
          const slash = raw.lastIndexOf('/')
          const parent = slash < 0 ? '' : raw.slice(0, slash)
          const query = raw.slice(slash + 1).toLocaleLowerCase()
          const entries = await this.bridge.request('entries', { path: parent, offset: 0 })
          if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'files.search', sessionId: requestSessionId, query: raw, entries: entries.entries.filter(item => item.name?.toLocaleLowerCase().includes(query)).slice(0, 30).map(item => ({ ...item, name: parent ? `${parent}/${item.name}` : item.name })) })
          return
        }
        if (message?.kind === 'stop') await this.bridge.request('stop')
        if (message?.kind === 'pin.toggle' && typeof message.eventId === 'string') {
          const sessionId = this.session.id
          const pins = await this.bridge.request('pins.toggle', { eventId: message.eventId, title: message.title, body: message.body })
          if (sessionId === this.session.id) { this.pins = pins; this.publish() }
        }
        if ((message?.kind === 'send' || message?.kind === 'revise') && typeof message.prompt === 'string' && message.prompt.trim()) {
          const sessionId = this.session.id
          await this.bridge.request(message.kind, { prompt: message.prompt, requestId: randomUUID(), eventId: message.eventId, chatReferences: message.chatReferences })
          if (sessionId === this.session.id) { view.webview.postMessage({ kind: 'sent', sessionId }); await this.refresh() }
        }
      } catch (error) {
        if (message?.kind === 'review.open' && requestSessionId === this.session.id) vscode.window.showErrorMessage(`Could not open recorded changes: ${String(error)}`)
        if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'error', sessionId: requestSessionId, error: String(error) })
      }
    })
  }
}

function chatsHtml(root) {
  const nonce = randomUUID().replace(/-/g, '')
  const project = (String(root || 'Project').split(/[\\/]/).filter(Boolean).pop() || 'Project').replace(/[&<>"']/g, '')
  return `<!doctype html><html><head><meta charset="UTF-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';"><style>
    body{font:13px var(--vscode-font-family);color:var(--vscode-foreground);background:var(--vscode-sideBar-background);margin:0;padding:12px}header{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:12px}h2{font-size:13px;margin:0}button{font:inherit;cursor:pointer;color:inherit}header button{background:transparent;border:0;border-radius:5px;padding:3px 7px}button:hover{background:var(--vscode-list-hoverBackground)}input{box-sizing:border-box;width:100%;padding:7px 9px;background:var(--vscode-input-background);color:var(--vscode-input-foreground);border:1px solid var(--vscode-input-border);border-radius:5px;outline:none}input:focus{border-color:var(--vscode-focusBorder)}#count{font-size:11px;opacity:.65;margin:12px 0 6px}#items{display:flex;flex-direction:column;gap:3px}.row{display:flex;align-items:center;border-radius:6px}.row.selected{background:var(--vscode-list-activeSelectionBackground);color:var(--vscode-list-activeSelectionForeground)}.chat{min-width:0;flex:1;display:block;width:100%;text-align:left;padding:9px 10px;border:0;border-radius:6px;background:transparent}.chat .name,.chat .meta{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.chat .meta{margin-top:4px;font-size:11px;opacity:.65}.unread{color:var(--vscode-notificationsInfoIcon-foreground);margin-right:5px}#menu{position:fixed;z-index:20;min-width:160px;max-height:calc(100vh - 12px);overflow:auto;padding:4px;background:var(--vscode-menu-background);border:1px solid var(--vscode-menu-border);border-radius:6px;box-shadow:0 8px 20px #0007}#menu button{display:block;width:100%;text-align:left;padding:7px;background:transparent;border:0;border-radius:4px}#menu button:hover,#menu button:focus-visible{background:var(--vscode-list-hoverBackground)}#dialog{margin-top:8px;padding:10px;background:var(--vscode-editorWidget-background);border:1px solid var(--vscode-focusBorder);border-radius:6px}#dialog[hidden],#menu[hidden]{display:none}#dialog p{margin:0 0 8px}#dialog .actions{display:flex;justify-content:flex-end;gap:6px;margin-top:8px}#dialog button{padding:5px 9px;background:var(--vscode-button-secondaryBackground);border:0;border-radius:4px}#dialog #confirm{background:var(--vscode-button-background)}#error{color:var(--vscode-errorForeground);font-size:11px;margin-top:8px;overflow-wrap:anywhere}
  </style></head><body><header><h2>${project} · Folio</h2><div><button id="new" title="New chat" aria-label="New chat">＋</button><button id="refresh" title="Refresh chats" aria-label="Refresh chats">↻</button></div></header><input id="search" type="search" placeholder="Search project chats" aria-label="Search project chats"><div id="count"></div><div id="items"></div><div id="menu" hidden></div><form id="dialog" hidden><p id="dialog-title"></p><input id="dialog-input" maxlength="255"><div class="actions"><button id="cancel" type="button">Cancel</button><button id="confirm" type="submit">Save</button></div></form><div id="error" role="status"></div><script nonce="${nonce}">
    const vscode=acquireVsCodeApi(),items=document.getElementById('items'),search=document.getElementById('search'),menu=document.getElementById('menu'),dialog=document.getElementById('dialog'),field=document.getElementById('dialog-input'),error=document.getElementById('error');let sessions=[],selectedId='',busy=false,pendingId='',pendingAction=null;
    function request(message){if(busy)return;busy=true;error.textContent='';vscode.postMessage(message)}
    function openDialog(title,value,action,needsInput){menu.hidden=true;pendingAction=action;document.getElementById('dialog-title').textContent=title;field.hidden=!needsInput;field.value=value||'';document.getElementById('confirm').textContent=action.kind==='delete'?'Delete':'Save';dialog.hidden=false;if(needsInput)field.focus()}
    function closeDialog(){dialog.hidden=true;pendingAction=null}
    function openMenu(s,x,y){menu.replaceChildren();const actions=[['Rename chat',()=>openDialog('Rename chat',s.title,{kind:'update',sessionId:s.id,field:'title'},true)],[s.pinned?'Unpin chat':'Pin chat',()=>request({kind:'update',sessionId:s.id,field:'pinned'})],[(s.latest_agent_event_seq||0)>(s.last_read_agent_event_seq||0)?'Mark as read':'Mark as unread',()=>request({kind:'read',sessionId:s.id,unread:!((s.latest_agent_event_seq||0)>(s.last_read_agent_event_seq||0))})],...(!s.archived?[['Fork chat',()=>request({kind:'fork',sessionId:s.id})]]:[]),[s.archived?'Unarchive chat':'Archive chat',()=>request({kind:'update',sessionId:s.id,field:'archived'})],['Delete chat',()=>openDialog('Delete chat and its history: '+s.title+'?',null,{kind:'delete',sessionId:s.id},false)]];for(const [label,run] of actions){const b=document.createElement('button');b.type='button';b.textContent=label;b.onclick=()=>{menu.hidden=true;run()};menu.append(b)}menu.hidden=false;menu.style.left=Math.max(6,Math.min(x,window.innerWidth-menu.offsetWidth-6))+'px';menu.style.top=Math.max(6,Math.min(y,window.innerHeight-menu.offsetHeight-6))+'px';menu.querySelector('button')?.focus()}
    function render(){const query=search.value.trim().toLocaleLowerCase(),visible=sessions.filter(s=>!query||s.title.toLocaleLowerCase().includes(query));document.getElementById('count').textContent=sessions.filter(s=>!s.archived).length+' project chats';items.replaceChildren();for(const s of visible){const row=document.createElement('div');row.className='row'+(s.id===selectedId?' selected':'');const b=document.createElement('button');b.className='chat';b.type='button';const name=document.createElement('span');name.className='name';if((s.latest_agent_event_seq||0)>(s.last_read_agent_event_seq||0)){const dot=document.createElement('span');dot.className='unread';dot.textContent='●';name.append(dot)}name.append(document.createTextNode((s.pinned?'📌 ':'')+(s.title||'Untitled chat')));const meta=document.createElement('span');meta.className='meta';meta.textContent=[s.backend,s.model,s.archived?'Archived':''].filter(Boolean).join(' · ');b.append(name,meta);b.disabled=!!s.archived;b.onclick=()=>{if(busy||s.id===selectedId||s.archived)return;busy=true;pendingId=s.id;vscode.postMessage({kind:'select',sessionId:s.id})};row.oncontextmenu=event=>{event.preventDefault();event.stopPropagation();openMenu(s,event.clientX,event.clientY)};row.append(b);items.append(row)}}
    document.getElementById('new').onclick=()=>request({kind:'create'});search.oninput=render;document.getElementById('refresh').onclick=()=>request({kind:'refresh'});document.getElementById('cancel').onclick=closeDialog;dialog.onsubmit=e=>{e.preventDefault();if(!pendingAction)return;const action={...pendingAction};if(action.field==='title'){action.value=field.value.trim();if(!action.value){error.textContent='Chat name cannot be empty.';return}}closeDialog();request(action)};document.addEventListener('pointerdown',event=>{if(!menu.hidden&&!menu.contains(event.target))menu.hidden=true});document.addEventListener('keydown',event=>{if(event.key==='Escape')menu.hidden=true});window.addEventListener('message',({data})=>{if(data.kind==='sessions'){sessions=data.sessions||[];selectedId=data.selectedId;if(!pendingId||selectedId===pendingId){busy=false;pendingId=''}error.textContent='';render()}if(data.kind==='error'){busy=false;pendingId='';error.textContent=data.error}});vscode.postMessage({kind:'ready'});
  </script></body></html>`
}

function agentHtml() {
  const nonce = randomUUID().replace(/-/g, '')
  const css = readFileSync(join(__dirname, 'chat-webview.css'), 'utf8')
  const vendorCss = readFileSync(join(__dirname, 'chat-webview.bundle.css'), 'utf8')
  const script = readFileSync(join(__dirname, 'chat-webview.bundle.js'), 'utf8')
  return `<!doctype html><html><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src https: data: blob:; media-src blob:; font-src data:; script-src 'nonce-${nonce}';"><style>${vendorCss}\n${css}</style></head><body><div id="root"></div><script nonce="${nonce}">${script}</script></body></html>`
}

class FolioTerminal {
  constructor(bridge) {
    this.bridge = bridge
    this.writeEmitter = new vscode.EventEmitter()
    this.closeEmitter = new vscode.EventEmitter()
    this.onDidWrite = this.writeEmitter.event
    this.onDidClose = this.closeEmitter.event
    this.data = payload => {
      this.writeEmitter.fire(payload.text)
      if (payload.receipt) void this.bridge.request('terminal.ack', { receipt: payload.receipt }).catch(() => undefined)
    }
    this.state = state => { if (state.state === 'error') this.writeEmitter.fire(`\r\n${state.error || 'Terminal error'}\r\n`) }
    this.disconnected = () => { this.writeEmitter.fire('\r\nFolio disconnected. Reopen this IDE from Folio.\r\n'); this.closeEmitter.fire() }
  }
  open(dimensions) {
    this.bridge.on('terminal.data', this.data)
    this.bridge.on('terminal.state', this.state)
    this.bridge.on('disconnected', this.disconnected)
    void this.bridge.request('terminal.open', { columns: dimensions?.columns || 80, rows: dimensions?.rows || 24 }).catch(error => this.writeEmitter.fire(String(error)))
  }
  handleInput(text) { void this.bridge.request('terminal.write', { text }) }
  scroll(lines) { return this.bridge.request('terminal.scroll', { lines }) }
  setDimensions(dimensions) { void this.bridge.request('terminal.resize', dimensions) }
  close() {
    this.bridge.off('terminal.data', this.data)
    this.bridge.off('terminal.state', this.state)
    this.bridge.off('disconnected', this.disconnected)
    void this.bridge.request('terminal.close').catch(() => undefined)
    this.writeEmitter.dispose()
    this.closeEmitter.dispose()
  }
}

async function activate(extensionContext) {
  const address = process.env.FOLIO_IDE_BRIDGE_ADDRESS
  const secret = process.env.FOLIO_IDE_BRIDGE_SECRET
  if (!address || !secret) {
    if (vscode.workspace.workspaceFolders?.some(folder => folder.uri.scheme === 'folio-remote')) {
      vscode.window.showErrorMessage('This project is disconnected. Open the IDE from its chat in Folio to restore files, chat and terminal.')
    }
    return
  }
  const bridge = new FolioBridge(address, secret)
  try { await bridge.connect() }
  catch (error) { vscode.window.showErrorMessage(`Folio IDE bridge: ${error}`); return }
  const context = await bridge.request('context')
  const directories = context.directories || [context.session.cwd]
  chatDirectory = uriPath(context.session.cwd)
  workspaceDirectories = directories.map(uriPath)
  const files = new FolioFileSystem(bridge)
  // Register before any workspace update can cause filesystem resolution or a
  // host restart. Chat restoration must not delay registration of the provider.
  extensionContext.subscriptions.push(
    { dispose: () => bridge.dispose() },
    vscode.workspace.registerFileSystemProvider('folio-remote', files, { isCaseSensitive: !/^\/[A-Z]:\//.test(chatDirectory) }),
    registerWorkspaceVideo(vscode, bridge, workspacePath)
  )
  const roots = directories.map(path => ({ uri: vscode.Uri.from({ scheme: 'folio-remote', path: uriPath(path) }), name: path.split(/[\\/]/).filter(Boolean).pop() || path }))
  if (vscode.workspace.workspaceFolders?.map(folder => folder.uri.path).join('\n') !== roots.map(folder => folder.uri.path).join('\n')) {
    vscode.workspace.updateWorkspaceFolders(0, vscode.workspace.workspaceFolders?.length || 0, ...roots)
  }
  const agent = new AgentView(bridge, context, extensionContext.workspaceState)
  const allowWorkspaceExecution = createWorkspaceTrustGate(vscode)
  let projectTerminal
  let projectPty
  const openProjectTerminal = () => {
    projectPty = new FolioTerminal(bridge)
    // The workbench wheel hook targets tmux only. ConPTY keeps local xterm scrollback.
    const name = context.renderer?.health?.capabilities?.windows_terminal?.available
      ? 'Folio Windows Terminal' : 'Folio Project Terminal'
    projectTerminal = vscode.window.createTerminal({ name, pty: projectPty })
    projectTerminal.show()
  }
  await vscode.commands.executeCommand('setContext', 'folio.connected', true)
  extensionContext.subscriptions.push(
    vscode.commands.registerCommand('folio.scrollProjectTerminal', async lines => {
      if (!Number.isSafeInteger(lines) || !lines || !vscode.window.terminals.includes(projectTerminal)) return
      await projectPty.scroll(lines)
    }),
    vscode.commands.registerCommand('folio.copyEditorSelection', async () => {
      const editor = vscode.window.activeTextEditor
      const document = editor?.document
      const selection = editor?.selection
      const eligible = document?.uri.scheme === 'folio-remote' && !document.isDirty
        && editor.selections.length === 1 && !selection.isEmpty
      const reference = eligible ? {
        path: workspacePath(document.uri),
        start: selection.start.line + 1,
        end: selection.end.line + (selection.end.character === 0 ? 0 : 1),
        text: document.getText(selection)
      } : null
      await vscode.commands.executeCommand('editor.action.clipboardCopyAction')
      const copied = reference && await vscode.env.clipboard.readText()
      agent.copiedSelection = copied && copied.replace(/\r\n/g, '\n') === reference.text.replace(/\r\n/g, '\n')
        ? reference : null
      agent.publishCopiedSelection()
    }),
    vscode.commands.registerCommand('folio.toggleTerminal', async () => {
      if (!allowWorkspaceExecution()) return
      if (projectTerminal && vscode.window.terminals.includes(projectTerminal)) {
        await vscode.commands.executeCommand('workbench.action.togglePanel')
      } else {
        openProjectTerminal()
      }
    }),
    registerCodeNavigation(vscode, bridge, allowWorkspaceExecution),
    vscode.workspace.registerTextDocumentContentProvider('folio-review', { provideTextDocumentContent: uri => reviewDocuments.get(uri.toString()) || '' }),
    vscode.window.registerWebviewViewProvider('folio.chats', { resolveWebviewView: view => agent.resolveChatsView(view) }, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.window.registerWebviewViewProvider('folio.chat', agent, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.commands.registerCommand('folio.refreshChat', () => agent.refresh()),
    vscode.commands.registerCommand('folio.newChat', async () => {
      try { await agent.createChat() }
      catch (error) { vscode.window.showErrorMessage(`Could not create chat: ${String(error)}`) }
    }),
    ...[['folio.keepChanges', true], ['folio.undoChanges', false]].map(([command, accept]) => vscode.commands.registerCommand(command, async uri => {
      const resource = uri || vscode.window.activeTextEditor?.document.uri
      const id = resource?.scheme === 'folio-review' ? resource.path.split('/')[1] : null
      const action = reviewActions.get(id)
      if (!action || action.sessionId !== agent.session.id) return
      if (!action.reviewable) { vscode.window.showInformationMessage('This comparison is read-only. Open the workspace file to edit it.'); return }
      try {
        await bridge.request('review.decide', { reviewId: id, accept })
        reviewActions.delete(id)
        if (!accept) await vscode.commands.executeCommand('workbench.action.closeActiveEditor')
      } catch (error) { vscode.window.showErrorMessage(String(error)) }
    })),
    vscode.commands.registerCommand('folio.openTerminal', async () => {
      if (!allowWorkspaceExecution()) return
      if (!projectTerminal || !vscode.window.terminals.includes(projectTerminal)) {
        openProjectTerminal()
      } else projectTerminal.show()
    })
  )
  try { await agent.restoreActiveTab() }
  catch (error) { vscode.window.showErrorMessage(`Folio: Could not restore the selected chat: ${error.message}`) }
  await vscode.commands.executeCommand('workbench.view.extension.folio')
  await vscode.commands.executeCommand('workbench.view.extension.folio-chat')
  vscode.window.setStatusBarMessage(`Folio: ${context.session.title}`, 8000)
}

function deactivate() {}
module.exports = { activate, deactivate }
