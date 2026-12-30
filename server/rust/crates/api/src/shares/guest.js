'use strict'
const $ = selector => document.querySelector(selector)
let csrf, source, pending = false
const call = async (path, value) => {
  const response = await fetch(location.pathname + '/' + path, value ? {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-chat-csrf': csrf || '' },
    body: JSON.stringify(value)
  } : {})
  if (!response.ok) throw Error()
  return response.json()
}
function render(state) {
  csrf = state.csrf
  $('h1').textContent = state.title
  $('section').hidden = true
  $('div').hidden = false
  $('#stop').disabled = !state.busy || pending
  $('aside').replaceChildren(...state.queued_turns.map((item, i, items) => {
    const row = document.createElement('article')
    row.append('Queued · ', item.prompt, document.createElement('br'))
    function add(label, action, values = () => ({})) {
      const button = document.createElement('button')
      button.textContent = label
      button.onclick = async () => {
        const fields = values()
        if (!fields) return
        button.disabled = true
        try {
          await call('controls', { action: 'queue.' + action, request_id: requestId(),
            payload: { id: item.queued_id, ...fields } })
        } catch { $('output').textContent = 'Queue changed. Refresh before trying again.' }
        finally { button.disabled = false }
      }
      row.append(button, ' ')
    }
    add('Edit', 'edit', () => {
      const prompt = window.prompt('Edit queued message', item.prompt)
      return prompt?.trim() && { prompt, expected_message_revision: item.message_revision }
    })
    if (i) add('Up', 'move', () => ({ direction: 'up', expected_adjacent_queued_id: items[i - 1].queued_id }))
    if (i + 1 < items.length) add('Down', 'move', () => ({ direction: 'down', expected_adjacent_queued_id: items[i + 1].queued_id }))
    add('Run now', 'run_now', () => !state.busy || window.confirm('Stop the current turn and start this one?') ? {} : null)
    add('Remove', 'delete')
    return row
  }))
  $('main').replaceChildren(...state.messages.map(message => {
    const block = document.createElement('article')
    block.dataset.role = message.role
    block.textContent = message.text
    for (const video of message.videos || []) {
      const player = document.createElement('video')
      player.controls = true
      player.preload = 'none'
      player.src = location.pathname + '/media/' + encodeURIComponent(video.id)
      block.append(player)
    }
    for (const file of message.files || []) {
      const link = document.createElement('a')
      link.textContent = file.filename
      link.download = file.filename
      link.href = location.pathname + '/files/' + encodeURIComponent(file.id)
      block.append(document.createElement('br'), link)
    }
    return block
  }))
}
function closeChat() {
  source?.close()
  csrf = null
  $('main').replaceChildren()
  $('aside').replaceChildren()
  $('section').hidden = false
  $('div').hidden = true
  $('output').textContent = 'Chat unavailable. Check your access token.'
}
async function connect() {
  try {
    render(await call('state'))
    $('output').textContent = ''
    source?.close()
    source = new EventSource(location.pathname + '/events')
    source.addEventListener('state', e => render(JSON.parse(e.data)))
    source.addEventListener('unavailable', closeChat)
    source.onerror = () => { if (source.readyState === EventSource.CLOSED) closeChat() }
  } catch { closeChat() }
}
$('#open').onclick = async () => {
  const invitation_token = $('input').value
  $('input').value = ''
  try { await call('redeem', { invitation_token }); await connect() } catch { closeChat() }
}
function requestId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), x => x.toString(16).padStart(2, '0')).join('')
}
async function submit(stop) {
  if (pending || !csrf) return
  const input = $('textarea'), file = $('[type=file]')
  pending = $('#send').disabled = $('#stop').disabled = input.disabled = file.disabled = true
  const request_id = requestId()
  try {
    if (stop) await call('controls', { action: 'turn.stop', payload: {}, request_id })
    else {
      const upload_ids = []
      if (file.files.length) {
        const blob = file.files[0]
        const result = await fetch(location.pathname + '/uploads', { method: 'POST', body: blob,
          headers: { 'x-chat-csrf': csrf, 'x-chat-filename': encodeURIComponent(blob.name) } })
        if (!result.ok) throw Error()
        upload_ids.push((await result.json()).id)
      }
      await call('prompts', { prompt: input.value, upload_ids, request_id })
      file.value = input.value = ''
    }
    $('output').textContent = 'Accepted'
  } catch { $('output').textContent = 'Acceptance unconfirmed. Check the chat before trying again.' }
  finally { pending = $('#send').disabled = input.disabled = file.disabled = false }
}
$('#send').onclick = () => submit(false)
$('#stop').onclick = () => submit(true)
connect()
