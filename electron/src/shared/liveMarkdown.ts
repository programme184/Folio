import { markdownLanguage } from '@codemirror/lang-markdown'

export const formats = ['heading', 'bold', 'italic', 'strike', 'code', 'quote', 'link', 'hide', 'todo', 'done'] as const
export type Format = typeof formats[number]
export type Span = { from: number, to: number, kind: Format }

const marks: Record<string, Format> = {
  StrongEmphasis: 'bold', Emphasis: 'italic', Strikethrough: 'strike', InlineCode: 'code',
  Blockquote: 'quote', Link: 'link', HeaderMark: 'hide', EmphasisMark: 'hide',
  StrikethroughMark: 'hide', QuoteMark: 'hide', CodeMark: 'hide', LinkMark: 'hide'
}

// Offsets refer to the original document, including CRLF in the native IDE.
export function spans(text: string): Span[] {
  const result: Span[] = []
  markdownLanguage.parser.parse(text).iterate({ enter(node) {
    const { name, from, to } = node
    if (name === 'FencedCode' || name === 'CodeBlock' || name === 'Image' || name === 'Autolink') return false
    let kind: Format | undefined = marks[name]
    if (name.startsWith('ATXHeading')) kind = 'heading'
    if (name === 'TaskMarker') kind = text[from + 1] === ' ' ? 'todo' : 'done'
    if ((name === 'URL' || name === 'LinkTitle') && node.node.parent?.name === 'Link') kind = 'hide'
    if (kind && to > from) result.push({ from, to, kind })
  } })
  return result
}

export function wrap(text: string, marker: string) {
  return text.length >= marker.length * 2 && text.startsWith(marker) && text.endsWith(marker)
    ? text.slice(marker.length, -marker.length) : marker + text + marker
}
