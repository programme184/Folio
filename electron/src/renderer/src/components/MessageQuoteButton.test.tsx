import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { MessageQuoteButton, appendMessageQuote } from './MessageQuoteButton'
afterEach(() => { cleanup(); window.getSelection()?.removeAllRanges() })
it('quotes this message selection and falls back to the full message', () => {
  const onQuote = vi.fn()
  render(<article data-event-id="message"><p>Selected words and remaining text</p><MessageQuoteButton text="Full message" onQuote={onQuote} /></article>)
  const text = screen.getByText('Selected words and remaining text').firstChild!
  const range = document.createRange(); range.setStart(text, 0); range.setEnd(text, 14)
  window.getSelection()?.addRange(range)
  fireEvent.click(screen.getByRole('button'))
  expect(onQuote).toHaveBeenLastCalledWith('Selected words')
  window.getSelection()?.removeAllRanges()
  fireEvent.click(screen.getByRole('button'))
  expect(onQuote).toHaveBeenLastCalledWith('Full message')
  expect(appendMessageQuote('Existing draft', 'first\nsecond')).toBe('Existing draft\n\n> first\n> second\n\n')
})
it('does not quote a selection from a different message', () => {
  const onQuote = vi.fn()
  render(<><p>Other message</p><article data-event-id="own"><MessageQuoteButton text="Own text" onQuote={onQuote} /></article></>)
  const range = document.createRange(); range.selectNodeContents(screen.getByText('Other message'))
  window.getSelection()?.addRange(range)
  fireEvent.click(screen.getByRole('button'))
  expect(onQuote).toHaveBeenCalledWith('Own text')
})
