// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { EditorView } from '@codemirror/view'
import { spans, wrap } from './liveMarkdown'
import { liveEditor } from '../renderer/src/components/liveEditor'

it('preserves UTF-16 and Windows offsets and leaves fenced examples alone', () => {
  const text = '# 你好🌱\r\n- [x] **done**\r\n~~~\r\n**literal**\r\n~~~'
  const tokens = spans(text)
  expect(tokens.filter(t => t.kind === 'bold').map(t => text.slice(t.from, t.to))).toEqual(['**done**'])
  expect(tokens.some(t => t.kind === 'done')).toBe(true)
  expect(wrap(wrap('word', '**'), '**')).toBe('word')
})

it('renders inactive lines, toggles a task and exposes syntax on the selected line', () => {
  const view = new EditorView({ parent: document.body, doc: 'intro\n# Heading\n- [ ] task\n**bold**', extensions: liveEditor })
  try {
    expect(view.dom.querySelector('.folio-md-heading')?.textContent).toContain('Heading')
    expect(view.dom.querySelector('.folio-md-bold')?.textContent).toContain('bold')
    view.dom.querySelector<HTMLInputElement>('input[type=checkbox]')!.click()
    expect(view.state.doc.line(3).text).toBe('- [x] task')
    view.dispatch({ selection: { anchor: 7 } })
    expect(view.dom.querySelector('.folio-md-heading')).toBeNull()
    expect(view.state.doc.line(2).text).toBe('# Heading')
  } finally { view.destroy() }
})
