export function stripDecorativeEmojiPrefixes(text: string): string {
  return text.replace(/^[ \t]*(?::[A-Za-z0-9_+\-]+:[ \t]*)+/gm, '')
}

export function normalizeMathDelimiters(text: string): string {
  let output = ''
  let index = 0
  let lineStart = true
  let fence: { character: string; length: number } | null = null
  let inlineTicks = 0

  while (index < text.length) {
    if (lineStart) {
      const lineEnd = text.indexOf('\n', index)
      const end = lineEnd < 0 ? text.length : lineEnd
      const marker = /^[ \t]*(`{3,}|~{3,})/.exec(text.slice(index, end))?.[1]
      if (fence || marker) {
        if (marker) {
          if (!fence) fence = { character: marker[0], length: marker.length }
          else if (marker[0] === fence.character && marker.length >= fence.length) fence = null
        }
        output += text.slice(index, end)
        if (lineEnd >= 0) output += '\n'
        index = lineEnd < 0 ? text.length : lineEnd + 1
        lineStart = true
        continue
      }
    }

    if (text[index] === '`') {
      let runLength = 1
      while (text[index + runLength] === '`') runLength += 1
      inlineTicks = inlineTicks === 0 ? runLength : runLength === inlineTicks ? 0 : inlineTicks
      output += text.slice(index, index + runLength)
      index += runLength
      lineStart = false
      continue
    }

    if (inlineTicks === 0 && text.startsWith('\\[', index)) {
      const closing = text.indexOf('\\]', index + 2)
      if (closing >= 0) {
        output += `\n\n$$\n${text.slice(index + 2, closing).trim()}\n$$\n\n`
        index = closing + 2
        lineStart = text[index - 1] === '\n'
        continue
      }
    }

    if (inlineTicks === 0 && text.startsWith('$$', index) && text[index - 1] !== '\\') {
      const closing = text.indexOf('$$', index + 2)
      if (closing >= 0) {
        output += `\n\n$$\n${text.slice(index + 2, closing).trim()}\n$$\n\n`
        index = closing + 2
        lineStart = true
        continue
      }
    }

    if (inlineTicks === 0 && text.startsWith('\\(', index)) {
      const closing = text.indexOf('\\)', index + 2)
      if (closing >= 0) {
        const body = text.slice(index + 2, closing).trim()
        // A matrix row break cannot stay inside an inline line box.
        output += /\\begin\{|\\\\/.test(body)
          ? `\n\n$$\n${body}\n$$\n\n`
          : `$${body}$`
        index = closing + 2
        lineStart = text[index - 1] === '\n'
        continue
      }
    }

    const character = text[index]
    output += character
    index += 1
    lineStart = character === '\n'
  }

  return output
}
