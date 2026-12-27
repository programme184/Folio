// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { EditorView } from '@codemirror/view'
import { liveEditor } from '../renderer/src/components/liveEditor'
import { wrap } from './liveMarkdown'

const sample = '# 手物交互流程与运行入口\n\n| 目录 | 职责 |\n|---|---|\n| [orga_hand/io](./io) | 归档、标注后的 `MANO` |\n| 渲染 | **测试** |'

it('renders a real GFM table and edits one cell without changing adjacent Markdown', () => {
  const view = new EditorView({parent: document.body, doc:sample, extensions:liveEditor()})
  try {
    const root = view.dom
    expect(root.querySelector('h1')?.textContent).toBe('手物交互流程与运行入口')
    expect(root.querySelectorAll('th')).toHaveLength(2)
    expect(root.querySelectorAll('td')).toHaveLength(4)
    expect(root.querySelector('a')?.textContent).toBe('orga_hand/io')
    expect(root.querySelector('code')?.textContent).toBe('MANO')
    root.querySelectorAll('td')[2].click()
    const input = root.querySelector<HTMLInputElement>('.folio-cell')!
    expect(input.value).toBe('渲染')
    input.value = '新内容'
    input.blur()
    expect(view.state.doc.toString()).toBe(sample.replace('渲染', '新内容'))
    expect(root.querySelector('strong')?.textContent).toBe('测试')
    root.querySelector('h1')!.click()
    expect(view.dom.querySelector('h1')).toBeNull()
    expect(view.state.doc.line(1).text).toBe('# 手物交互流程与运行入口')
  } finally { view.destroy() }
})

it('sanitizes HTML, preserves code fences and uses the workspace image resolver', () => {
  const view = new EditorView({parent: document.body,
    doc: '<div align="center"><img src="image.png" onerror="danger()"></div>\n\n~~~js\n**not bold**\n~~~\n\n- [ ] task',
    extensions:liveEditor(path => 'agentsdock-media://workspace/' + path)})
  try {
    expect(view.dom.querySelector('img')?.getAttribute('src')).toBe('agentsdock-media://workspace/image.png')
    expect(view.dom.querySelector('[onerror]')).toBeNull()
    expect(view.dom.querySelector('pre code')?.textContent).toContain('**not bold**')
    view.dom.querySelector<HTMLInputElement>('input[type=checkbox]')!.click()
    expect(view.state.doc.toString()).toContain('[x] task')
    expect(wrap(wrap('word', '**'), '**')).toBe('word')
  } finally { view.destroy() }
})

it('spaces rendered paragraphs without phantom lines and preserves editable separators', () => {
  const doc = '# 标题\n\n第一段\n\n\n## 方法\n\n第二段'
  const view = new EditorView({ parent: document.body, doc, extensions: liveEditor() })
  try {
    expect(view.contentDOM.querySelectorAll('.folio-block')).toHaveLength(4)
    expect(view.contentDOM.querySelectorAll('.cm-line')).toHaveLength(0)
    view.dispatch({ selection: { anchor: doc.indexOf('第一段') } })
    expect(view.contentDOM.querySelectorAll('.cm-line')).toHaveLength(1)
    expect(view.contentDOM.querySelector('.cm-line')?.textContent).toBe('第一段')
    view.dispatch({ selection: { anchor: doc.indexOf('第一段') - 1 } })
    expect(view.contentDOM.querySelector('.cm-line')).not.toBeNull()
    expect(view.state.doc.toString()).toBe(doc)
  } finally { view.destroy() }
})
