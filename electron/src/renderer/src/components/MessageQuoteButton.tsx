import type { MouseEvent } from 'react'

/** Quotes only a selection inside this message; otherwise quotes the whole message. */
export function MessageQuoteButton({ text, onQuote }: { text: string; onQuote: (text: string) => void }) {
  const quote = (event: MouseEvent<HTMLButtonElement>) => {
    const root = event.currentTarget.closest('[data-event-id]')
    const selection = window.getSelection()
    const selected = selection && !selection.isCollapsed && root?.contains(selection.anchorNode) && root.contains(selection.focusNode)
      ? selection.toString() : ''
    onQuote(selected.trim() || text)
  }
  return <button type="button" className="copy-button" title="Quote message or selection" aria-label="Quote message or selection" onMouseDown={event => event.preventDefault()} onClick={quote}>❞</button>
}

export function appendMessageQuote(draft: string, text: string): string {
  return `${draft}${draft && !draft.endsWith('\n\n') ? draft.endsWith('\n') ? '\n' : '\n\n' : ''}${text.split(/\r?\n/).map(line => `> ${line}`).join('\n')}\n\n`
}
