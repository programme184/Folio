import { createRequire } from 'node:module'
import { expect, it } from 'vitest'
const { openChatTab, closeChatTab } = createRequire(import.meta.url)('../../ide-extension/chat-tabs.js')
it('keeps existing chats open and does not duplicate a selected tab', () => {
  expect(openChatTab(['a'], 'b')).toEqual(['a', 'b'])
  expect(openChatTab(['a', 'b'], 'a')).toEqual(['a', 'b'])
})
it('closes only a tab and selects its nearest surviving neighbor', () => {
  expect(closeChatTab(['a', 'b', 'c'], 'b', 'b')).toEqual({ ids: ['a', 'c'], activeId: 'c' })
  expect(closeChatTab(['a', 'b'], 'b', 'a')).toEqual({ ids: ['b'], activeId: 'b' })
  expect(closeChatTab(['a'], 'a', 'a')).toEqual({ ids: ['a'], activeId: 'a' })
})
