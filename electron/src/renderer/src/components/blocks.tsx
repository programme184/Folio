import { markdownLanguage } from '@codemirror/lang-markdown'
import { StateEffect, StateField, type EditorState } from '@codemirror/state'
import { EditorView, Decoration, WidgetType } from '@codemirror/view'
import { renderToStaticMarkup } from 'react-dom/server'
import Markdown, { defaultUrlTransform } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import rehypeRaw from 'rehype-raw'
import rehypeSanitize from 'rehype-sanitize'
import rehypeHighlight from 'rehype-highlight'
import rehypeKatex from 'rehype-katex'
import 'katex/dist/katex.min.css'
import './blocks.css'

export type ResolveImage = (path: string) => string | undefined
const edit = StateEffect.define<number>()
const finish = StateEffect.define<null>()

function html(text: string, image?: ResolveImage) {
  return renderToStaticMarkup(<Markdown
    remarkPlugins={[remarkGfm, remarkMath]}
    rehypePlugins={[rehypeRaw, rehypeSanitize, rehypeHighlight, rehypeKatex]}
    urlTransform={(url, key) => key === 'src' ? image?.(url) || '' : defaultUrlTransform(url)}
    components={{
      img: ({node, src, ...props}) => src ? <img {...props} loading="lazy" src={src}/> : <span>{props.alt}</span>,
      a: ({node, ...props}) => <a {...props} draggable={false}/>,
      td: ({node, ...props}) => <td {...props} data-start={node?.position?.start.offset} data-end={node?.position?.end.offset}/>,
      th: ({node, ...props}) => <th {...props} data-start={node?.position?.start.offset} data-end={node?.position?.end.offset}/>
    }}
  >{text}</Markdown>)
}

class Block extends WidgetType {
  constructor(readonly text: string, readonly image?: ResolveImage, readonly leading = 0) { super() }
  eq(other: Block) { return other.leading === this.leading && other.text === this.text && other.image === this.image }
  toDOM(view: EditorView) {
    const box = document.createElement('div')
    box.className = 'folio-block'
    box.innerHTML = html(this.text, this.image)
    const offset = () => view.posAtDOM(box) + this.leading
    box.querySelectorAll<HTMLInputElement>('li.task-list-item > input[type=checkbox]').forEach((input, i) => {
      const task = [...this.text.matchAll(/^(?:\s*|>\s*)[-*+]\s+\[[ xX]\]/gm)][i]
      if (!task || view.state.readOnly) return
      input.disabled = false
      input.onchange = () => {
        const from = offset() + task.index! + task[0].length - 2
        view.dispatch({ changes: { from, to: from + 1, insert: input.checked ? 'x' : ' ' }, effects: finish.of(null) })
      }
    })
    box.onclick = event => {
      const target = event.target as HTMLElement
      if (target.closest('input,textarea')) return
      const link = target.closest('a')
      if (link) {
        event.preventDefault()
        if (event.ctrlKey || event.metaKey) {
          const href = link.getAttribute('href')
          if (href && /^https?:\/\//i.test(href)) window.open(href, '_blank', 'noopener,noreferrer')
          return
        }
      }
      if (view.state.readOnly || !window.getSelection()?.isCollapsed) return
      const from = offset()
      const cell = target.closest<HTMLElement>('td[data-start],th[data-start]')
      if (cell && !event.altKey) {
        const raw = this.text.slice(Number(cell.dataset.start), Number(cell.dataset.end))
        const body = raw.replace(/^\|/, '').replace(/(?<!\\)\|$/, '')
        const value = body.trim()
        const start = from + Number(cell.dataset.start) + Number(raw.startsWith('|')) + body.indexOf(value)
        const input = document.createElement('input')
        input.className = 'folio-cell'
        input.value = value
        const old = [...cell.childNodes]
        cell.replaceChildren(input)
        input.focus()
        input.select()
        input.onkeydown = e => {
          e.stopPropagation()
          if (e.key === 'Escape') { input.value = value; input.blur() }
          if (e.key === 'Enter' && !e.isComposing) input.blur()
          if ((e.ctrlKey || e.metaKey) && e.key === 's') {
            e.preventDefault()
            input.blur()
            view.contentDOM.dispatchEvent(new KeyboardEvent('keydown', {
              key: 's', code: 'KeyS', ctrlKey: e.ctrlKey, metaKey: e.metaKey, bubbles: true
            }))
          }
        }
        input.onblur = () => {
          input.onblur = null
          cell.replaceChildren(...old)
          if (input.value === value || !box.isConnected || view.state.readOnly) return
          if (view.state.sliceDoc(start, start + value.length) !== value) return
          view.dispatch({ changes: { from: start, to: start + value.length,
            insert: input.value.replace(/(?<!\\)\|/g, '\\|') }, effects: finish.of(null) })
        }
        return
      }
      const caret = document.caretRangeFromPoint?.(event.clientX, event.clientY)
      const value = caret?.startContainer.nodeType === 3 ? caret.startContainer.textContent : null
      const index = value ? this.text.indexOf(value) : -1
      const anchor = from + (index >= 0 && caret ? index + caret.startOffset : 0)
      view.dispatch({ selection: { anchor }, effects: edit.of(from) })
      view.focus()
    }
    return box
  }
}

function render(state: EditorState, editing: boolean, image?: ResolveImage) {
  const text = state.doc.toString()
  const ranges = []
  const selected = (from: number, to: number) =>
    editing && state.selection.ranges.some(r => r.from <= to && r.to >= from)
  let pending = -1
  for (let node = markdownLanguage.parser.parse(text).topNode.firstChild; node; node = node.nextSibling) {
    const from = state.doc.lineAt(node.from).from, to = state.doc.lineAt(node.to).to
    if (from >= to || (ranges.length && ranges[ranges.length - 1].to > from)) continue
    // Inclusive boundaries avoid CodeMirror creating a text line on either
    // side of a rendered block. Cover blank separators with the preceding
    // widget, or with the next widget when the preceding block is being edited.
    const next = node.nextSibling
    const separator = next ? state.doc.lineAt(next.from).from - 1 : to
    const compact = separator > to && !selected(to + 1, separator) && !text.slice(to, separator).trim()
    if (selected(from, to)) {
      pending = compact ? to + 1 : -1
      continue
    }
    const start = pending < 0 ? from : pending
    pending = -1
    const widget = new Block(text.slice(from, to), image, from - start)
    ranges.push(Decoration.replace({ block: true, widget, inclusive: true }).range(start, compact ? separator : to))
  }
  return Decoration.set(ranges)
}

export function blocks(image?: ResolveImage) {
  const field = StateField.define<ReturnType<typeof render>>({
    create: state => render(state, false, image),
    update(previous, tr) {
      if (tr.effects.some(e => e.is(finish))) return render(tr.state, false, image)
      if (tr.docChanged || tr.selection || tr.effects.some(e => e.is(edit)) ||
          tr.startState.readOnly !== tr.state.readOnly) return render(tr.state, true, image)
      return previous
    },
    provide: f => EditorView.decorations.from(f)
  })
  return [field, EditorView.domEventHandlers({
    blur(_event, view) {
      queueMicrotask(() => {
        if (view.dom.isConnected && !view.hasFocus && !view.dom.contains(document.activeElement))
          view.dispatch({ effects: finish.of(null) })
      })
    }
  })]
}
