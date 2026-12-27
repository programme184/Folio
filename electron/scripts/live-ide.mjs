import * as vscode from 'vscode'
import { formats, spans, wrap } from '../src/shared/liveMarkdown'

export function activate(context) {
  const styles = {
    heading: { fontWeight: 'bold', color: new vscode.ThemeColor('textLink.foreground') },
    bold: { fontWeight: 'bold' }, italic: { fontStyle: 'italic' },
    strike: { textDecoration: 'line-through' },
    code: { backgroundColor: new vscode.ThemeColor('textCodeBlock.background') },
    quote: { fontStyle: 'italic', opacity: '0.82' },
    link: { textDecoration: 'underline' },
    hide: { opacity: '0', letterSpacing: '-0.55em' },
    todo: { before: { contentText: '☐ ', color: new vscode.ThemeColor('editor.foreground') }, color: 'transparent', letterSpacing: '-0.55em' },
    done: { before: { contentText: '☑ ', color: '#49ac86' }, color: 'transparent', letterSpacing: '-0.55em' }
  }
  const types = new Map(formats.map(k => [k, vscode.window.createTextEditorDecorationType(styles[k])]))
  const cache = new WeakMap()
  const raw = new WeakSet()
  function refresh(editor) {
    if (!editor) return
    const doc = editor.document
    if (doc.languageId !== 'markdown' && !cache.has(doc)) return
    const ranges = new Map(formats.map(k => [k, []]))
    if (doc.languageId === 'markdown' && !raw.has(doc) && doc.uri.scheme !== 'folio-review') {
      if (cache.get(doc)?.version !== doc.version)
        cache.set(doc, { version: doc.version, tokens: spans(doc.getText()) })
      for (const token of cache.get(doc).tokens) {
        const start = doc.positionAt(token.from)
        const end = doc.positionAt(token.to)
        if (editor.selections.some(s => s.start.line <= end.line && start.line <= s.end.line)) continue
        ranges.get(token.kind).push(new vscode.Range(start, end))
      }
    }
    for (const [kind, type] of types) editor.setDecorations(type, ranges.get(kind))
  }
  const all = () => vscode.window.visibleTextEditors.forEach(refresh)
  const command = (id, fn) => vscode.commands.registerTextEditorCommand('folioMarkdown.' + id, fn)
  context.subscriptions.push(...types.values(),
    vscode.window.onDidChangeVisibleTextEditors(all),
    vscode.window.onDidChangeTextEditorSelection(e => refresh(e.textEditor)),
    vscode.workspace.onDidChangeTextDocument(e => {
      for (const editor of vscode.window.visibleTextEditors) if (editor.document === e.document) refresh(editor)
    }),
    command('source', editor => {
      if (raw.has(editor.document)) raw.delete(editor.document)
      else raw.add(editor.document)
      all()
    }),
    command('task', (editor, edit) => {
      const line = editor.document.lineAt(editor.selection.active.line)
      const match = /^\s*(?:[-*+]|\d+[.)])\s+\[([ xX])\]/.exec(line.text)
      if (!match) return
      const i = match[0].length - 2
      edit.replace(new vscode.Range(line.lineNumber, i, line.lineNumber, i + 1), match[1] === ' ' ? 'x' : ' ')
    }),
    ...[['bold', '**'], ['italic', '*']].map(([id, marker]) => command(id, (editor, edit) => {
      for (const selection of editor.selections) {
        if (!selection.isEmpty) edit.replace(selection, wrap(editor.document.getText(selection), marker))
      }
    })))
  all()
}
