import { readFile, writeFile, copyFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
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

// The Folio PTY is a tmux attachment. Its older lines live in the server's
// pane history, so the workbench's local xterm buffer cannot scroll to them.
export function patchFolioTerminalScroll(source) {
  const anchor = 'this._register(i.raw.onData(async a=>{await this._handleOnData(a)}))'
  const before = 'this._register(this._processManager.onProcessData(a=>this._onProcessData(a))),' + anchor
  const hook = [
    'if(!this.shellLaunchConfig.customPtyImplementation||this.shellLaunchConfig.name!=="Folio Project Terminal")return',
    'let remainder=0',
    'i.raw.attachCustomWheelEventHandler(event=>{',
    'if(!event.deltaY||event.ctrlKey||Math.abs(event.deltaX)>Math.abs(event.deltaY)||i.raw.modes.mouseTrackingMode!=="none")return true',
    'event.preventDefault();event.stopPropagation()',
    'const total=remainder+event.deltaY*(event.deltaMode===1?1:event.deltaMode===2?i.raw.rows:1/24)',
    'const whole=Math.trunc(total);const lines=Math.max(-80,Math.min(80,whole))',
    'remainder=whole===lines?total-whole:0',
    'if(lines)void this._commandService.executeCommand("folio.scrollProjectTerminal",lines).catch(()=>{})',
    'return false})'
  ].join('\n')
  const after = before.replace(anchor, `(()=>{\n${hook}\n})(),${anchor}`)
  if (source.includes(after)) return source
  if (source.split(before).length !== 2) throw new Error('Unsupported Code OSS workbench: expected one terminal input hook. Revalidate upstream before packaging.')
  return source.replace(before, after)
}

// Use the same tree as the native IDE icon. Remove the theme-specific
// watermark overrides so changing the color theme cannot restore old artwork.
export function patchFolioIcons(css) {
  const tree = '../../media/folio-tree.png'
  const result = css
    .replace(/\.monaco-workbench\.(?:vs-dark|hc-light|hc-black)[^{}]*\.letterpress\{background-image:url\(["']?\.\.\/\.\.\/media\/letterpress-(?:dark|hcLight|hcDark)\.svg["']?\);?\}/g, '')
    .replace(/\.\.\/\.\.\/media\/(?:code-icon|letterpress-light)\.svg/g, tree)
  for (const selector of ['window-appicon', 'letterpress']) {
    const rules = result.match(new RegExp('\\.' + selector + '[^{}]*\\{[^{}]*\\}', 'g')) || []
    if (!rules.some(rule => rule.includes(tree)) || rules.some(rule => rule.includes('.svg')))
      throw new Error('Unsupported IDE icon rule: ' + selector)
  }
  return result
}

export async function patchWorkbench(appDirectory) {
  const productPath = join(appDirectory, 'product.json')
  const product = JSON.parse(await readFile(productPath, 'utf8'))
  const base = 'vs/workbench/workbench.desktop.main'
  const scripts = [
    ['js', source => patchFolioTerminalScroll(patchFolioWorkspaceDrop(source))],
    ['css', patchFolioIcons]
  ]
  const changes = await Promise.all(scripts.map(async ([extension, patch]) => {
    const key = base + '.' + extension
    const file = join(appDirectory, 'out', key)
    const source = await readFile(file, 'utf8')
    return { key, file, source, patched: patch(source) }
  }))
  const icon = fileURLToPath(new URL('../ide-extension/folio-ide-icon.png', import.meta.url))
  await copyFile(icon, join(appDirectory, 'out/media/folio-tree.png'))
  for (const { key, file, source, patched } of changes) {
    if (source !== patched) await writeFile(file, patched)
    product.checksums[key] = createHash('sha256').update(patched).digest('base64').replace(/=+$/, '')
  }
  await writeFile(productPath, JSON.stringify(product, null, '\t'))
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (!process.argv[2]) throw new Error('Usage: node patch-ide-workbench.mjs <Code OSS resources/app>')
  await patchWorkbench(resolve(process.argv[2]))
  console.log('Folio IDE icons, workspace drop and terminal history verified.')
}
