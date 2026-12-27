import { EditorView, keymap } from '@codemirror/view'
import { EditorState, Prec, Transaction } from '@codemirror/state'
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands'
import { searchKeymap } from '@codemirror/search'
import { markdown } from '@codemirror/lang-markdown'
import { liveEditor } from '../src/renderer/src/components/liveEditor'

const api = acquireVsCodeApi()
let view, receiving = false
window.addEventListener('message', ({data}) => {
  if (typeof data?.text !== 'string') return
  if (view) {
    if (data.text !== view.state.doc.toString()) {
      receiving = true
      try {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: data.text },
          annotations: Transaction.addToHistory.of(false) })
      } finally { receiving = false }
    }
    return
  }
  view = new EditorView({
    parent: document.body,
    doc: data.text,
    extensions: [
      EditorState.readOnly.of(data.readOnly), EditorView.editable.of(!data.readOnly),
      history(), markdown(), liveEditor(path => {
        if (!data.root || /^(?:[a-z]+:|[\\/]|#)/i.test(path)) return
        return new URL(path, data.root).href
      }),
      Prec.highest(keymap.of([{key:'Mod-s', run: () => { api.postMessage({save:true}); return true }}])),
      keymap.of([...defaultKeymap, ...historyKeymap, ...searchKeymap]),
      EditorView.updateListener.of(update => {
        if (update.docChanged && !receiving)
          api.postMessage({ base: update.startState.doc.toString(), text: update.state.doc.toString() })
      })
    ]
  })
})
api.postMessage({ready:true})
