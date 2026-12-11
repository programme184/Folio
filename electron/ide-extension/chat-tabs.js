// Project-scoped tab state. Closing a tab never deletes its chat.
function openChatTab(ids, id) { return ids.includes(id) ? ids : [...ids, id] }
function closeChatTab(ids, activeId, id) {
  if (!ids.includes(id) || ids.length <= 1) return { ids, activeId }
  const index = ids.indexOf(id), next = ids.filter(value => value !== id)
  return { ids: next, activeId: activeId === id ? next[Math.min(index, next.length - 1)] : activeId }
}
module.exports = { openChatTab, closeChatTab }
