import { EditorView, Decoration, ViewPlugin, WidgetType, keymap, type ViewUpdate } from '@codemirror/view'
import { EditorSelection, Prec } from '@codemirror/state'
import { spans, wrap, type Span } from '@shared/liveMarkdown'

class Task extends WidgetType {
  constructor(readonly done: boolean) { super() }
  eq(other: Task) { return this.done === other.done }
  toDOM(view: EditorView) {
    const input = document.createElement('input')
    input.type = 'checkbox'
    input.checked = this.done
    input.disabled = view.state.readOnly
    input.setAttribute('aria-label', 'Toggle task')
    input.onchange = () => {
      if (view.state.readOnly) return
      const from = view.posAtDOM(input)
      if (/^\[[ xX]\]$/.test(view.state.sliceDoc(from, from + 3))) {
        view.dispatch({ changes: { from, to: from + 3, insert: input.checked ? '[x]' : '[ ]' } })
      }
    }
    return input
  }
}

function render(view: EditorView, tokens: Span[]) {
  const { doc, selection } = view.state
  const active = selection.ranges.map(r => [doc.lineAt(r.from).from, doc.lineAt(r.to).to])
  return Decoration.set(tokens.flatMap(({ from, to, kind }) => {
    if (!view.visibleRanges.some(r => from < r.to && to > r.from)) return []
    if (active.some(([a,b]) => from <= b && to >= a)) return []
    const decoration = kind === 'hide' ? Decoration.replace({})
      : kind === 'todo' || kind === 'done' ? Decoration.replace({ widget: new Task(kind === 'done') })
      : Decoration.mark({ class: 'folio-md-' + kind })
    if (kind === 'hide' && doc.lineAt(from).number !== doc.lineAt(to).number) return []
    return [decoration.range(from, to)]
  }), true)
}

export const liveEditor = [
  EditorView.lineWrapping,
  EditorView.theme({
    '.cm-content': { lineHeight: '1.7', padding: '18px 5%' },
    '.folio-md-heading': { fontSize: '1.3em', fontWeight: '700' },
    '.folio-md-bold': { fontWeight: '700' },
    '.folio-md-italic': { fontStyle: 'italic' },
    '.folio-md-strike': { textDecoration: 'line-through' },
    '.folio-md-code': { backgroundColor: '#8496ac30', borderRadius: '3px' },
    '.folio-md-quote': { borderLeft: '3px solid #719986', paddingLeft: '8px' },
    '.folio-md-link': { textDecoration: 'underline', color: '#468ac9' }
  }),
  Prec.highest(keymap.of([['Mod-b', '**'], ['Mod-i', '*']].map(([key, marker]) => ({
    key, run(view: EditorView) {
      if (view.state.readOnly) return false
      const changes = view.state.changeByRange(range => {
        const insert = wrap(view.state.sliceDoc(range.from, range.to), marker)
        const start = range.from + (range.empty ? marker.length : 0)
        return { changes: { from: range.from, to: range.to, insert },
          range: EditorSelection.range(start, range.empty ? start : range.from + insert.length) }
      })
      view.dispatch(changes)
      return true
    }
  })))),
  ViewPlugin.fromClass(class {
    tokens: Span[]
    decorations
    constructor(view: EditorView) {
      this.tokens = spans(view.state.doc.toString())
      this.decorations = render(view, this.tokens)
    }
    update(update: ViewUpdate) {
      if (update.docChanged) this.tokens = spans(update.state.doc.toString())
      if (update.docChanged || update.selectionSet || update.viewportChanged || update.startState.readOnly !== update.state.readOnly)
        this.decorations = render(update.view, this.tokens)
    }
  }, { decorations: v => v.decorations })
]
