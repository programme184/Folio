import { build } from 'vite'
import { fileURLToPath } from 'node:url'
import path from 'node:path'
import { copyFileSync, existsSync } from 'node:fs'
import { patchWorkbench } from './patch-ide-workbench.mjs'

const root = path.dirname(fileURLToPath(import.meta.url))
for (const directory of ['../../dist/Folio-IDE-Code-OSS/resources/app', '../../dist/Folio-local/linux-unpacked/Folio-IDE-Code-OSS/resources/app']) {
  const app = path.resolve(root, directory)
  if (existsSync(path.join(app, 'out/vs/workbench/workbench.desktop.main.js'))) await patchWorkbench(app)
  // Code OSS resolves its Linux window icon from the bundled product resources,
  // not the outer application directory. Updating the latter has no effect on
  // the icon registered by the running IDE window.
  const linuxIcon = path.join(app, 'resources/linux/code.png')
  if (existsSync(linuxIcon)) copyFileSync(path.join(root, '../ide-extension/folio-ide-icon.png'), linuxIcon)
}
for (const [entry, bundle] of [['chat-webview.jsx', 'chat-webview'], ['workspace-video-webview.jsx', 'workspace-video']]) await build({
  configFile: false,
  root: path.resolve(root, '..'),
  logLevel: 'warn',
  define: { 'process.env.NODE_ENV': '"production"' },
  resolve: { alias: {
    '@shared': path.resolve(root, '../src/shared'),
    '@': path.resolve(root, '../src/renderer/src')
  } },
  build: {
    emptyOutDir: false,
    outDir: 'ide-extension',
    lib: { entry: `ide-extension/${entry}`, formats: ['iife'], name: 'FolioIdeWebview', fileName: () => `${bundle}.bundle.js` },
    cssCodeSplit: false,
    minify: true,
    rollupOptions: { output: { inlineDynamicImports: true, assetFileNames: `${bundle}.bundle.[ext]` } }
  }
})

await build({
  configFile: false,
  root: path.resolve(root, '..'),
  build: {
    target: 'es2022',
    emptyOutDir: false,
    outDir: 'ide-extension/live-markdown',
    lib: { entry: 'scripts/document.js', formats: ['iife'], name: 'FolioDocument', fileName: () => 'document.js' },
    cssCodeSplit: false,
    rollupOptions: { output: { inlineDynamicImports: true, assetFileNames: 'document.[ext]' } }
  },
  define: { 'process.env.NODE_ENV': '"production"' }
})
