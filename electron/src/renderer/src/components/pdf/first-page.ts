import type { PDFDocumentProxy, PDFPageProxy } from 'pdfjs-dist'

export type PageText = Awaited<ReturnType<PDFPageProxy['getTextContent']>>
interface Snapshot {
  pixels: OffscreenCanvas
  text: PageText
}

// Keep one frame per parsed document. The owning document cache is limited
// to three idle documents. Oversized canvases are always released directly.
const frames = new WeakMap<PDFDocumentProxy, Snapshot>()
const MAX_PIXELS = 3 * 1024 * 1024

export function rememberFirstPage(pdf: PDFDocumentProxy, canvas: HTMLCanvasElement, text: PageText) {
  const { width, height } = canvas
  if (!width || !height || width * height > MAX_PIXELS || typeof OffscreenCanvas === 'undefined') return
  const previous = frames.get(pdf)
  if (previous?.pixels.width === width && previous.pixels.height === height) return
  try {
    const pixels = new OffscreenCanvas(width, height)
    const context = pixels.getContext('2d')
    if (!context) return
    context.drawImage(canvas, 0, 0)
    frames.set(pdf, { pixels, text })
  } catch {
    // Allocation can fail under memory pressure. Continue page disposal.
    frames.delete(pdf)
  }
}

export function restoreFirstPage(pdf: PDFDocumentProxy, canvas: HTMLCanvasElement): PageText | null {
  const frame = frames.get(pdf)
  if (!frame || frame.pixels.width !== canvas.width || frame.pixels.height !== canvas.height) return null
  const context = canvas.getContext('2d')
  if (!context) return null
  try {
    context.drawImage(frame.pixels, 0, 0)
    return frame.text
  } catch {
    frames.delete(pdf)
    return null
  }
}
