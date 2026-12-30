import { rememberFirstPage, restoreFirstPage, type PageText } from './first-page'
import { TextLayer, type PDFDocumentProxy, type PDFPageProxy, type RenderTask } from 'pdfjs-dist'
import { glyphsFromTextContent, indexPaperPage, paperWordPieces, type PaperPageIndex } from '@shared/paper-passages'

const PAPER_OUTPUT_SCALE_LIMIT = 2
export function paperOutputScale(devicePixelRatio: number): number {
  const ratio = Number.isFinite(devicePixelRatio) && devicePixelRatio > 0 ? devicePixelRatio : 1
  return Math.min(ratio, PAPER_OUTPUT_SCALE_LIMIT)
}

export function paperScrollAnchor(scrollTop: number, scrollHeight: number): number {
  if (!(scrollHeight > 0)) return 0
  return Math.min(1, Math.max(0, scrollTop / scrollHeight))
}

export function paperScrollTopForAnchor(anchor: number, scrollHeight: number): number {
  if (!(scrollHeight > 0) || !(anchor > 0)) return 0
  return anchor * scrollHeight
}

interface PageSlot {
  pageNumber: number
  article: HTMLElement
  canvas?: HTMLCanvasElement
  firstPageText?: PageText
  token: number
  renderTask: RenderTask | null
  layer: TextLayer | null
  wanted: boolean
}

export async function presentPaper(input: {
  root: HTMLElement
  pdf: PDFDocumentProxy
  width: number
  zoom: number
  indexes: { current: PaperPageIndex[] }
  isActive: () => boolean
  bindCancel: (cancel: () => void) => void
  painted: () => void
  failed: () => void
}) {
  const { root, pdf, width, zoom, indexes, isActive } = input
  const first = await pdf.getPage(1)
  if (!isActive()) return
  const estimate = pageViewport(first, width, zoom)
  const records = new Map<Element, PageSlot>()
  const queue = new Set<PageSlot>()
  let running = 0
  const release = (record: PageSlot) => {
    queue.delete(record)
    record.wanted = false
    record.token++
    record.renderTask?.cancel()
    record.renderTask = null
    record.layer?.cancel()
    record.layer = null
    record.article.replaceChildren()
    if (record.firstPageText && record.canvas) {
      rememberFirstPage(pdf, record.canvas, record.firstPageText)
      record.firstPageText = undefined
    }
    if (record.canvas) record.canvas.width = record.canvas.height = 0
    record.canvas = undefined
    indexes.current = indexes.current.filter(index => index.page !== record.pageNumber)
  }
  const paint = async (record: PageSlot) => {
    const token = ++record.token
    const active = () => isActive() && record.token === token && record.wanted
    try {
      const page = record.pageNumber === 1 ? first : await pdf.getPage(record.pageNumber)
      if (!active()) return
      const viewport = page === first ? estimate : pageViewport(page, width, zoom)
      const canvas = record.canvas = document.createElement('canvas')
      const textHost = document.createElement('div')
      textHost.className = 'textLayer'
      record.article.append(canvas, textHost)
      record.article.style.width = record.canvas.style.width = viewport.width + 'px'
      record.article.style.height = record.canvas.style.height = viewport.height + 'px'
      record.article.style.setProperty('--scale-factor', String(viewport.scale))
      const scale = paperOutputScale(window.devicePixelRatio || 1)
      record.canvas.width = Math.floor(viewport.width * scale)
      record.canvas.height = Math.floor(viewport.height * scale)
      let text = record.pageNumber === 1 ? restoreFirstPage(pdf, record.canvas) : null
      if (!text) {
        const task = record.renderTask = page.render({
          canvas: record.canvas, viewport, background: '#ffffff',
          transform: scale === 1 ? undefined : [scale, 0, 0, scale, 0, 0]
        })
        const [content] = await Promise.all([page.getTextContent(), task.promise])
        if (!active()) return
        text = content
        if (record.pageNumber === 1) record.firstPageText = text
      }
      const layer = record.layer = new TextLayer({ textContentSource: text, container: textHost, viewport })
      await layer.render()
      if (!active()) return
      tagTextDivs(layer.textDivs, layer.textContentItemsStr, record.pageNumber)
      indexes.current.push(indexPaperPage(record.pageNumber, glyphsFromTextContent(text.items)))
      indexes.current.sort((a, b) => a.page - b.page)
      input.painted()
    } catch (error) {
      if (active() && !isCancelled(error)) {
        release(record)
        input.failed()
      }
    } finally {
      if (active()) record.renderTask = null
    }
  }
  function drain() {
    while (isActive() && running < 2 && queue.size) {
      const top = root.scrollTop
      const priority = (r: PageSlot) => Math.max(0, top - r.article.offsetTop - r.article.offsetHeight,
        r.article.offsetTop - top - root.clientHeight)
      const record = [...queue].reduce((a, b) => priority(a) <= priority(b) ? a : b)
      queue.delete(record)
      running++
      void paint(record).finally(() => { running--; drain() })
    }
  }
  const observer = typeof IntersectionObserver === 'function' ? new IntersectionObserver(entries => {
    if (!isActive()) return
    for (const entry of entries) {
      const record = records.get(entry.target)
      if (!record || record.wanted === entry.isIntersecting) continue
      if (!entry.isIntersecting) release(record)
      else {
        record.wanted = true
        queue.add(record)
      }
    }
    drain()
  }, { root, rootMargin: '50% 0px' }) : null
  input.bindCancel(() => {
    observer?.disconnect()
    queue.clear()
    for (const record of records.values()) if (record.wanted) release(record)
  })
  const fragment = document.createDocumentFragment()
  for (let n = 1; n <= pdf.numPages; n++) {
    const record = createPageSlot(estimate, n)
    records.set(record.article, record)
    fragment.append(record.article)
  }
  const anchor = paperScrollAnchor(root.scrollTop, root.scrollHeight)
  root.replaceChildren(fragment)
  root.scrollTop = paperScrollTopForAnchor(anchor, root.scrollHeight)
  indexes.current = []
  // Kick off the initial page without waiting for the first observer delivery.
  // PDF.js can start decoding while the browser computes the other intersections.
  if (root.scrollTop === 0) {
    const initial = records.get(root.firstElementChild!)
    if (initial) {
      initial.wanted = true
      queue.add(initial)
    }
  }
  for (const record of records.values()) {
    if (observer) observer.observe(record.article)
    else if (!record.wanted) {
      record.wanted = true
      queue.add(record)
    }
  }
  drain()
}

function pageViewport(page: PDFPageProxy, width: number, zoom: number) {
  const base = page.getViewport({ scale: 1 })
  const scale = Math.max(0.2, ((width - 28) / base.width) * zoom)
  return page.getViewport({ scale })
}

function createPageSlot(viewport: ReturnType<typeof pageViewport>, pageNumber: number): PageSlot {
  const article = document.createElement('article')
  article.className = 'paper-page'
  article.dataset.paperPage = String(pageNumber)
  article.style.width = `${viewport.width}px`
  article.style.height = `${viewport.height}px`
  article.style.setProperty('--scale-factor', String(viewport.scale))
  return {
    pageNumber,
    article,
    token: 0,
    renderTask: null,
    layer: null,
    wanted: false
  }
}

function tagTextDivs(divs: HTMLElement[], strings: string[], pageNumber: number): void {
  let glyphIndex = 0
  for (let index = 0; index < divs.length; index += 1) {
    const value = strings[index] ?? ''
    if (!value) continue
    glyphIndex = tagPaperTextSpan(divs[index], value, pageNumber, glyphIndex)
  }
}

/** Give each word in a line its own span so a drag can stop on a word or a short phrase. */
export function tagPaperTextSpan(span: HTMLElement, text: string, pageNumber: number, glyphIndex: number): number {
  const pieces = paperWordPieces(text)
  span.dataset.paperPage = String(pageNumber)
  if (pieces.length <= 1) {
    span.dataset.paperItem = String(glyphIndex)
    return glyphIndex + 1
  }
  delete span.dataset.paperItem
  const end = [...span.childNodes].find(node => node instanceof HTMLBRElement)
  span.replaceChildren()
  let cursor = 0
  for (const piece of pieces) {
    if (piece.start > cursor) span.append(document.createTextNode(text.slice(cursor, piece.start)))
    const word = document.createElement('span')
    word.dataset.paperItem = String(glyphIndex)
    word.dataset.paperPage = String(pageNumber)
    word.textContent = piece.text
    span.append(word)
    glyphIndex += 1
    cursor = piece.end
  }
  if (cursor < text.length) span.append(document.createTextNode(text.slice(cursor)))
  if (end) span.append(end)
  return glyphIndex
}

export function isCancelled(error: unknown): boolean {
  const name = error instanceof Error ? error.name : ''
  return name === 'AbortException' || name === 'RenderingCancelledException' || name === 'AbortError'
}
