const vscode = require('vscode')
const net = require('node:net')
const { randomUUID } = require('node:crypto')
const { EventEmitter } = require('node:events')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')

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
      if (this.buffer.length > 5000000) { this.socket.destroy(); return }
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

const fileType = kind => kind === 'directory' ? vscode.FileType.Directory : vscode.FileType.File
const relativePath = uri => decodeURIComponent(uri.path).replace(/^\/+/, '')

class FolioFileSystem {
  constructor(bridge) {
    this.bridge = bridge
    this.revisions = new Map()
    this.changes = new vscode.EventEmitter()
    this.onDidChangeFile = this.changes.event
    bridge.on('timelineEvent', event => {
      if (typeof event?.type === 'string' && /file|patch|edit|tool/.test(event.type)) {
        this.changes.fire([{ type: vscode.FileChangeType.Changed, uri: vscode.Uri.parse('folio-remote:/') }])
      }
    })
    bridge.on('files.changed', () => this.changes.fire([{ type: vscode.FileChangeType.Changed, uri: vscode.Uri.parse('folio-remote:/') }]))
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
    const path = relativePath(uri)
    if (!path) return { kind: 'directory', size: 0, mtime_ns: 0 }
    const parts = path.split('/')
    const name = parts.pop()
    const parent = parts.join('/')
    const entry = (await this.entries(parent)).find(item => item.name === name)
    if (!entry) throw vscode.FileSystemError.FileNotFound(uri)
    return entry
  }
  async stat(uri) {
    const entry = await this.entry(uri)
    return { type: fileType(entry.kind), ctime: 0, mtime: Math.floor((entry.mtime_ns || 0) / 1000000), size: entry.size || 0 }
  }
  async readDirectory(uri) { return (await this.entries(relativePath(uri))).map(entry => [entry.name, fileType(entry.kind)]) }
  async readFile(uri) {
    const file = await this.bridge.request('file', { path: relativePath(uri) })
    this.revisions.set(relativePath(uri), file.revision)
    return Buffer.from(file.content, 'utf8')
  }
  async writeFile(uri, content, options) {
    const path = relativePath(uri)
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
    await this.bridge.request('create', { path: relativePath(uri), kind: 'directory' })
    this.changes.fire([{ type: vscode.FileChangeType.Created, uri }])
  }
  async delete(uri, options) {
    const entry = await this.entry(uri)
    await this.bridge.request('delete', { path: relativePath(uri), revision: entry.revision, recursive: options.recursive })
    this.revisions.delete(relativePath(uri))
    this.changes.fire([{ type: vscode.FileChangeType.Deleted, uri }])
  }
  async rename(oldUri, newUri, options) {
    if (oldUri.path.slice(0, oldUri.path.lastIndexOf('/')) !== newUri.path.slice(0, newUri.path.lastIndexOf('/'))) {
      throw vscode.FileSystemError.Unavailable('Moving files between folders is not available in this IDE connection.')
    }
    const entry = await this.entry(oldUri)
    if (!options.overwrite) {
      try { await this.entry(newUri); throw vscode.FileSystemError.FileExists(newUri) }
      catch (error) { if (!(error instanceof vscode.FileSystemError && error.code === 'FileNotFound')) throw error }
    }
    await this.bridge.request('rename', { path: relativePath(oldUri), name: newUri.path.split('/').pop(), revision: entry.revision })
    this.revisions.delete(relativePath(oldUri))
    this.changes.fire([{ type: vscode.FileChangeType.Deleted, uri: oldUri }, { type: vscode.FileChangeType.Created, uri: newUri }])
  }
  watch() { return { dispose() {} } }
}

class AgentView {
  constructor(bridge, context) {
    this.bridge = bridge
    this.context = context
    this.session = context.session
    this.sessions = context.sessions || [context.session]
    this.routeTargets = context.routeTargets || []
    this.capabilities = context.capabilities || {}
    this.pins = []
    this.events = new Map()
    this.files = new Map()
    this.hasMore = false
    this.selection = 0
    bridge.on('timelineEvent', event => {
      if (event.session_id !== this.session.id) return
      this.events.set(event.id || String(event.seq), event); this.publish()
    })
    bridge.on('timeline', snapshot => {
      if (snapshot.session?.id === this.session.id) this.merge(snapshot.events || [], snapshot.hasMoreEvents, snapshot.files || [])
    })
    bridge.on('files.changed', () => { void this.refresh().catch(() => undefined) })
    bridge.on('sessions', sessions => { this.sessions = sessions; this.publishList() })
    bridge.on('routeTargets', targets => { this.routeTargets = targets; this.publish() })
    bridge.on('session', session => {
      if (session.id !== this.session.id) return
      this.session = session
      this.publishList()
      this.publish()
    })
    bridge.on('connection', connected => this.view?.webview.postMessage({ kind: 'connection', connected }))
    bridge.on('disconnected', () => this.view?.webview.postMessage({ kind: 'connection', connected: false }))
  }
  merge(events, hasMore, files = []) {
    for (const event of events) this.events.set(event.id || String(event.seq), event)
    for (const file of files) this.files.set(file.id, file)
    if (typeof hasMore === 'boolean') this.hasMore = hasMore
    this.publish()
  }
  publish() { this.view?.webview.postMessage({ kind: 'events', session: this.session, events: [...this.events.values()], files: [...this.files.values()], routeTargets: this.routeTargets, capabilities: this.capabilities, pins: this.pins, hasMore: this.hasMore }) }
  publishList() { this.listView?.webview.postMessage({ kind: 'sessions', sessions: this.sessions, selectedId: this.session.id }) }
  async refreshList() { this.sessions = await this.bridge.request('sessions'); this.publishList() }
  async select(sessionId) {
    if (sessionId === this.session.id) return
    const selection = ++this.selection
    const session = await this.bridge.request('select', { sessionId })
    if (selection !== this.selection) return
    this.session = session
    this.events.clear()
    this.files.clear()
    this.pins = []
    this.hasMore = false
    this.publishList()
    this.publish()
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
    const snapshot = await this.bridge.request('timeline')
    if (this.session.id === sessionId && snapshot.session?.id === sessionId) this.merge(snapshot.events || [], snapshot.hasMoreEvents, snapshot.files || [])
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
    view.webview.html = chatsHtml(this.context.session.cwd)
    view.webview.onDidReceiveMessage(async message => {
      try {
        if (message?.kind === 'ready') this.publishList()
        if (message?.kind === 'refresh') await this.refreshList()
        if (message?.kind === 'select' && typeof message.sessionId === 'string') await this.select(message.sessionId)
      } catch (error) { view.webview.postMessage({ kind: 'error', error: String(error) }) }
    })
  }
  resolveWebviewView(view) {
    this.view = view
    view.webview.options = { enableScripts: true }
    view.webview.html = agentHtml()
    view.webview.onDidReceiveMessage(async message => {
      const requestSessionId = this.session.id
      try {
        if ((message?.kind === 'media.read' || message?.kind === 'media.save') && typeof message.fileId === 'string' && typeof message.requestId === 'string') {
          const sessionId = this.session.id
          try {
            const result = await this.bridge.request(message.kind, { fileId: message.fileId, offset: message.offset })
            if (this.session.id === sessionId) view.webview.postMessage({ kind: 'media.response', requestId: message.requestId, sessionId, result })
          } catch (error) {
            if (this.session.id === sessionId) view.webview.postMessage({ kind: 'media.response', requestId: message.requestId, sessionId, error: String(error) })
          }
          return
        }
        if (message?.kind === 'ready') { this.publish(); await this.refresh(); await this.refreshPins() }
        if (message?.kind === 'refresh') { await this.refresh(); await this.refreshPins() }
        if (message?.kind === 'older') await this.older()
        if (message?.kind === 'terminal') await vscode.commands.executeCommand('folio.openTerminal')
        if (message?.kind === 'openExternal' && typeof message.url === 'string' && /^(https?:|mailto:)/i.test(message.url)) await vscode.env.openExternal(vscode.Uri.parse(message.url))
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
        if (requestSessionId === this.session.id) view.webview.postMessage({ kind: 'error', sessionId: requestSessionId, error: String(error) })
      }
    })
  }
}

function chatsHtml(root) {
  const nonce = randomUUID().replace(/-/g, '')
  const project = (String(root || 'Project').split(/[\\/]/).filter(Boolean).pop() || 'Project').replace(/[&<>"']/g, '')
  return `<!doctype html><html><head><meta charset="UTF-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';"><style>
    body{font:13px var(--vscode-font-family);color:var(--vscode-foreground);background:var(--vscode-sideBar-background);margin:0;padding:12px}header{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:12px}h2{font-size:13px;margin:0}button{font:inherit;cursor:pointer}#refresh{background:transparent;border:0;color:var(--vscode-foreground);font-size:17px}input{box-sizing:border-box;width:100%;padding:7px 9px;background:var(--vscode-input-background);color:var(--vscode-input-foreground);border:1px solid var(--vscode-input-border);border-radius:5px;outline:none}input:focus{border-color:var(--vscode-focusBorder)}#count{font-size:11px;opacity:.65;margin:12px 0 6px}#items{display:flex;flex-direction:column;gap:3px}.chat{display:block;text-align:left;width:100%;padding:9px 10px;border:0;border-radius:6px;background:transparent;color:var(--vscode-foreground)}.chat:hover{background:var(--vscode-list-hoverBackground)}.chat.selected{background:var(--vscode-list-activeSelectionBackground);color:var(--vscode-list-activeSelectionForeground)}.chat .name{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.chat .meta{display:block;margin-top:4px;font-size:11px;opacity:.65}.unread{color:var(--vscode-notificationsInfoIcon-foreground);margin-right:5px}#error{color:var(--vscode-errorForeground);font-size:11px;margin-top:8px;overflow-wrap:anywhere}
  </style></head><body><header><h2>${project} · Folio</h2><button id="refresh" title="Refresh chats" aria-label="Refresh chats">↻</button></header><input id="search" type="search" placeholder="Search project chats" aria-label="Search project chats"><div id="count"></div><div id="items"></div><div id="error"></div><script nonce="${nonce}">
    const vscode=acquireVsCodeApi();const items=document.getElementById('items');const search=document.getElementById('search');let sessions=[];let selectedId='';let busy=false;let pendingId='';
    function render(){const query=search.value.trim().toLocaleLowerCase();const visible=sessions.filter(s=>!query||s.title.toLocaleLowerCase().includes(query));document.getElementById('count').textContent=sessions.length+' project chats';items.replaceChildren();for(const s of visible){const b=document.createElement('button');b.className='chat'+(s.id===selectedId?' selected':'');b.type='button';const name=document.createElement('span');name.className='name';if((s.latest_agent_event_seq||0)>(s.last_read_agent_event_seq||0)){const dot=document.createElement('span');dot.className='unread';dot.textContent='●';name.append(dot)}name.append(document.createTextNode(s.title||'Untitled chat'));const meta=document.createElement('span');meta.className='meta';meta.textContent=[s.backend,s.model].filter(Boolean).join(' · ');b.append(name,meta);b.onclick=()=>{if(busy||s.id===selectedId)return;busy=true;pendingId=s.id;vscode.postMessage({kind:'select',sessionId:s.id})};items.append(b)}}
    search.oninput=render;document.getElementById('refresh').onclick=()=>vscode.postMessage({kind:'refresh'});window.addEventListener('message',({data})=>{if(data.kind==='sessions'){sessions=data.sessions||[];selectedId=data.selectedId;if(!pendingId||selectedId===pendingId){busy=false;pendingId=''}document.getElementById('error').textContent='';render()}if(data.kind==='error'){busy=false;pendingId='';document.getElementById('error').textContent=data.error}});vscode.postMessage({kind:'ready'});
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
  if (!address || !secret) return
  const bridge = new FolioBridge(address, secret)
  try { await bridge.connect() }
  catch (error) { vscode.window.showErrorMessage(`Folio IDE bridge: ${error}`); return }
  const context = await bridge.request('context')
  const files = new FolioFileSystem(bridge)
  const agent = new AgentView(bridge, context)
  extensionContext.subscriptions.push(
    vscode.workspace.registerFileSystemProvider('folio-remote', files, { isCaseSensitive: true }),
    vscode.window.registerWebviewViewProvider('folio.chats', { resolveWebviewView: view => agent.resolveChatsView(view) }, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.window.registerWebviewViewProvider('folio.chat', agent, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.commands.registerCommand('folio.refreshChat', () => agent.refresh()),
    vscode.commands.registerCommand('folio.openTerminal', () => {
      const terminal = vscode.window.createTerminal({ name: 'Folio Project Terminal', pty: new FolioTerminal(bridge) })
      terminal.show()
    }),
    { dispose: () => bridge.dispose() }
  )
  await vscode.commands.executeCommand('workbench.view.extension.folio')
  await vscode.commands.executeCommand('workbench.view.extension.folio-chat')
  vscode.window.setStatusBarMessage(`Folio: ${context.session.title}`, 8000)
}

function deactivate() {}
module.exports = { activate, deactivate }
