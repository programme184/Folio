import { effectiveFileContentType, isEditorTextFile, isPreviewableFile } from '@shared/file-content-type'
/** Transport-only adapter. All chat/composer/media/diff rendering comes from Folio. */
export function createIdeRendererBridge(vscode) {
  const pending = new Map()
  const preferences = new Map()
  const views = new Map()
  const staged = new Map()
  const media = new Map()
  const mediaLoading = new Set()
  const mediaListeners = new Map()
  let sessionId = ''
  let mediaGeneration = 0
  let serial = 0
  const listeners = new Map()
  const emit = (name, value) => { for (const listener of listeners.get(name) || []) listener(value) }
  const rpc = (op, data = {}) => new Promise((resolve, reject) => {
    const requestId = String(++serial)
    const owner = sessionId
    const timer = setTimeout(() => { pending.delete(requestId); reject(new Error('The IDE bridge request timed out.')) }, 60000)
    pending.set(requestId, { resolve, reject, owner, timer })
    vscode.postMessage({ kind: 'rpc', requestId, sessionId: owner, op, data })
  })
  const call = (method, ...args) => rpc('renderer.api', { method, args })
  const exact = id => { if (id !== sessionId) throw new Error('The selected chat changed.') }
  const scoped = method => async (id, ...args) => { exact(id); return call(method, ...args) }
  const group = methods => new Proxy(methods, { get(target, key) { if (key === 'then') return undefined; if (key in target) return target[key]; return async () => { throw new Error(`This IDE action is unavailable: ${String(key)}`) } } })
  const stage = file => {
    if (!file.type.startsWith('image/')) throw new Error('Only image clipboard attachments are connected in this IDE build.')
    if (file.size > 32 * 1024 * 1024) throw new Error('The image exceeds the 32 MB IDE limit.')
    const path = 'ide-image:' + (++serial)
    staged.set(path, file)
    return { path, name: file.name, size: file.size, type: file.type }
  }
  const base64 = bytes => { let text = ''; for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...bytes.subarray(i, i + 8192)); return btoa(text) }
  const bytes = encoded => Uint8Array.from(atob(encoded), char => char.charCodeAt(0))
  const persisted = key => ['draft:', 'draft-chat-references:', 'draft-team-references:', 'draft-prompt-revision:'].some(prefix => key === prefix + sessionId)
  const getPreference = async (key, fallback) => persisted(key) ? call('preference.get', key, fallback) : preferences.get(key) ?? fallback
  const setPreference = async (key, value) => { if (persisted(key)) return call('preference.set', key, value); preferences.set(key, value) }
  const api = {
    sharedChat: false,
    events: { on(name, listener) { const bucket = listeners.get(name) || new Set(); bucket.add(listener); listeners.set(name, bucket); return () => bucket.delete(listener) } },
    preferences: { get: getPreference, set: setPreference, getScoped: (_scope, key, fallback) => getPreference(key, fallback), setScoped: (_scope, key, value) => setPreference(key, value), setClosingScoped: (_scope, key, value) => setPreference(key, value) },
    native: group({ analyticsDisabled: true, confirm: message => rpc('confirm', { message }), log: async () => {}, writeClipboard: text => call('clipboard.write', text), openExternal: async url => vscode.postMessage({ kind: 'openExternal', url }) }),
    runtime: { catalog: refresh => call('runtime', refresh) },
    sessions: group({ update: scoped('session.update'), reloadProvider: scoped('session.reload'), markRead: scoped('session.read') }),
    sideQuestions: {
      read: (_scope, id) => scoped('sideChat.read')(id),
      submit: (_scope, id, input) => scoped('sideChat.submit')(id, input),
      stop: (_scope, id, requestId) => scoped('sideChat.stop')(id, requestId),
      clear: (_scope, id, sideChatId) => scoped('sideChat.clear')(id, sideChatId),
      ask: (_scope, id, input) => scoped('sideChat.ask')(id, input),
      cancel: (_scope, id, requestId) => scoped('sideChat.cancel')(id, requestId),
      close: (_scope, id, sideChatId) => scoped('sideChat.close')(id, sideChatId),
    },
    providerCommands: { list: scoped('commands') },
    agentRoutes: group({ list: (_scope, id) => { exact(id); return call('routes') } }),
    turns: { send: input => { exact(input.sessionId); return rpc('send', { ...input, requestId: crypto.randomUUID() }) }, revise: input => { exact(input.sessionId); return rpc('revise', input) }, stop: id => { exact(id); return rpc('stop') } },
    codex: group({ runtime: scoped('codex.runtime'), loadThread: scoped('codex.load') }), claude: group({ runtime: scoped('claude.runtime') }),
    queue: group({
      list: scoped('queue'),
      update: scoped('queue.update'),
      remove: scoped('queue.remove'),
      move: scoped('queue.move'),
      runNow: scoped('queue.runNow'),
      skipCrossChatDelivery: scoped('queue.skipCrossChatDelivery')
    }),
    pins: group({ list: (_scope, id) => { exact(id); return rpc('pins.list') }, put: (_scope, item) => { exact(item.sessionId); return call('pin.put', item) }, remove: (_scope, id, itemId) => { exact(id); return call('pin.remove', itemId) } }),
    diffs: { get: scoped('diff') },
    workspace: group({ chatImage: scoped('workspace.chatImage'), search: scoped('workspace.search') }),
    timeline: group({
      open: async id => { exact(id); return rpc('timeline') },
      older: scoped('timeline.older'), historicalOlder: (id, before, limit) => { exact(id); return call('timeline.older', before, limit, true) },
      around: scoped('timeline.around'), index: scoped('timeline.index'), findEvent: scoped('timeline.find'), search: scoped('timeline.search'),
      saveViewState: async (_scope, value) => { views.set(value.sessionId, value) }, saveClosingViewState: async (_scope, value) => { views.set(value.sessionId, value) },
      getViewState: async (_scope, id) => views.get(id) || null, trace: scoped('trace')
    }),
    files: group({
      pathForFile: () => '', stageNativeFiles: async files => files.map(stage), stageNativeFile: async file => stage(file),
      stageClipboardImage: async (data, name, type) => stage(new File([data], name, { type })),
      choose: () => new Promise(resolve => { const input = document.createElement('input'); input.type = 'file'; input.accept = 'image/*'; input.multiple = true; input.onchange = () => resolve(Array.from(input.files || []).map(stage)); input.oncancel = () => resolve([]); input.click() }),
      upload: async (id, paths) => {
        exact(id)
        const native = []
        for (const path of paths) { const file = staged.get(path); if (!file) throw new Error('Paste the image again.'); native.push(await call('file.stageImage', base64(new Uint8Array(await file.arrayBuffer())), file.name, file.type)) }
        exact(id)
        const result = await call('file.upload', native.map(file => file.path))
        for (const path of paths) staged.delete(path)
        return result
      },
      mediaURL: (_profile, _generation, id, fileId) => id === sessionId ? media.get(fileId) : undefined,
      subscribeMediaURL: (_profile, _generation, id, file, listener) => {
        if (id !== sessionId) return () => {}
        const bucket = mediaListeners.get(file.id) || new Set()
        mediaListeners.set(file.id, bucket)
        bucket.add(listener)
        void loadMedia(file)
        return () => {
          bucket.delete(listener)
          if (!bucket.size && mediaListeners.get(file.id) === bucket) mediaListeners.delete(file.id)
        }
      },
      findEvent: scoped('file.event'),
      previewBytes: async (id, fileId) => { exact(id); return bytes(await call('file.preview', fileId)) },
      save: async (id, file) => { exact(id); return rpc('media.save', { fileId: file.id }) },
      open: async (id, file) => {
        exact(id)
        if (file.source_path && (isEditorTextFile(file) || isPreviewableFile(file))) {
          vscode.postMessage({ kind: 'file.open', sessionId: id, reference: { path: file.source_path } })
        } else {
          await rpc('media.save', { fileId: file.id })
        }
      },
      openLinked: async (id, path) => {
        exact(id)
        path = path.replace(/^file:\/\//i, '')
        try { path = decodeURIComponent(path) } catch { /* Keep literal percent signs in paths. */ }
        vscode.postMessage({ kind: 'file.open', sessionId: id, reference: { path } })
      }
    })
  }
  async function loadMedia(file) {
    const owner = mediaGeneration
    const key = owner + ':' + file.id
    if (media.has(file.id) || mediaLoading.has(key)) return
    mediaLoading.add(key)
    try {
      const chunks = []
      let offset = 0, total = 0, type = ''
      do {
        const part = await rpc('media.read', { fileId: file.id, offset })
        if (owner !== mediaGeneration) return
        const data = bytes(part.data)
        if (!Number.isSafeInteger(part.total) || part.total > 100 * 1024 * 1024 || !data.length
          || offset + data.length > part.total || (total && total !== part.total)) throw new Error('Invalid IDE media byte range.')
        const delivered = part.contentType?.split(';', 1)[0].trim().toLowerCase()
        const format = /^(image|video)\//.test(delivered) ? delivered : effectiveFileContentType(file)
        if (type && format !== type) throw new Error('IDE media type changed during the download.')
        type = format
        chunks.push(data)
        offset += data.length
        total = part.total
      } while (offset < total)
      media.set(file.id, URL.createObjectURL(new Blob(chunks, { type })))
      for (const listener of mediaListeners.get(file.id) || []) listener()
    } catch (error) {
      if (owner === mediaGeneration) emit('ide:error', String(error))
    } finally {
      mediaLoading.delete(key)
    }
  }
  return { api, rpc, call, emit,
    select(id) { if (id !== sessionId) { sessionId = id; mediaGeneration++; for (const request of pending.values()) { clearTimeout(request.timer); request.reject(new Error('The selected chat changed.')) } pending.clear(); for (const url of media.values()) URL.revokeObjectURL(url); media.clear(); mediaListeners.clear() } },
    receive(data) { const request = pending.get(data.requestId); if (!request) return; clearTimeout(request.timer); pending.delete(data.requestId); if (data.error || data.sessionId !== request.owner || request.owner !== sessionId) request.reject(new Error(data.error || 'The selected chat changed.')); else request.resolve(data.result) },
    cancelPending() { for (const request of pending.values()) { clearTimeout(request.timer); request.reject(new Error('Folio disconnected.')) } pending.clear() },
    mediaFileId: source => [...media].find(([, url]) => url === source)?.[0],
    copyImage: fileId => call('file.copyImage', fileId)
  }
}
