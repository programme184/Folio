export function wrap(text: string, marker: string) {
  return text.length >= marker.length * 2 && text.startsWith(marker) && text.endsWith(marker)
    ? text.slice(marker.length, -marker.length) : marker + text + marker
}
