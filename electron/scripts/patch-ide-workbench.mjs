import { readFile, writeFile, copyFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { createHash } from 'node:crypto'

// Keep Code OSS's iframe drag shield. Forward workspace drops caught by that
// shield only for Folio Chat, through the existing host-to-webview channel.
export function patchFolioWorkspaceDrop(source) {
  const before = '_startBlockingIframeDragEvents(){this.element&&(this.element.style.pointerEvents="none")}'
  const after = '_startBlockingIframeDragEvents(){if(this.providedViewType==="folio.chat"&&this.element&&!this._folioDropTarget){const target=this.element.parentElement;this._folioDropTarget=target;const over=e=>{if(Array.from(e.dataTransfer?.types||[]).some(t=>t==="text/uri-list"||t==="application/vnd.code.uri-list")){e.preventDefault();e.stopPropagation();e.dataTransfer.dropEffect="copy"}},drop=e=>{const raw=e.dataTransfer?.getData("application/vnd.code.uri-list")||e.dataTransfer?.getData("text/uri-list");if(!raw)return;e.preventDefault();e.stopPropagation();this._send("message",{message:{kind:"workspace.drop",uris:raw.split(/\\r?\\n/).filter(v=>v&&!v.startsWith("#"))},transfer:[]})};target.addEventListener("dragover",over);target.addEventListener("drop",drop);this._register({dispose:()=>{target.removeEventListener("dragover",over);target.removeEventListener("drop",drop)}})}this.element&&(this.element.style.pointerEvents="none")}'
  if (source.includes(after)) return source
  if (source.split(before).length !== 2) throw new Error('Unsupported Code OSS workbench: expected one webview drag shield. Revalidate upstream before packaging.')
  return source.replace(before, after)
}

export async function patchWorkbench(appDirectory) {
  const file = join(appDirectory, 'out/vs/workbench/workbench.desktop.main.js')
  const source = await readFile(file, 'utf8')
  const patched = patchFolioWorkspaceDrop(source)
  if (source === patched) return
  await copyFile(file, `${file}.folio-before-workspace-drop`, 1).catch(error => { if (error.code !== 'EEXIST') throw error })
  await writeFile(file, patched)
  const productPath = join(appDirectory, 'product.json')
  const product = JSON.parse(await readFile(productPath, 'utf8'))
  product.checksums['vs/workbench/workbench.desktop.main.js'] = createHash('sha256').update(patched).digest('base64').replace(/=+$/, '')
  await writeFile(productPath, JSON.stringify(product, null, '\t'))
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (!process.argv[2]) throw new Error('Usage: node patch-ide-workbench.mjs <Code OSS resources/app>')
  await patchWorkbench(resolve(process.argv[2]))
  console.log('Folio Chat workspace drop support verified.')
}
