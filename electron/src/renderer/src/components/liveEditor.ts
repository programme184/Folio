import { EditorView, keymap } from '@codemirror/view'
import { EditorSelection, Prec } from '@codemirror/state'
import { wrap } from '../../../shared/liveMarkdown'
import { blocks, type ResolveImage } from './blocks'

export function liveEditor(image?: ResolveImage) {
  return [
  blocks(image),
  EditorView.lineWrapping,
  EditorView.theme({ '.cm-content': { lineHeight: '1.7', padding: '16px 4%' } }),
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
  ]
}
