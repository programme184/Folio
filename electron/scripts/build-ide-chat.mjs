import { build } from 'vite'
import { fileURLToPath } from 'node:url'
import path from 'node:path'

const root = path.dirname(fileURLToPath(import.meta.url))
await build({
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
    lib: { entry: 'ide-extension/chat-webview.jsx', formats: ['iife'], name: 'FolioIdeChat', fileName: () => 'chat-webview.bundle.js' },
    cssCodeSplit: false,
    minify: true,
    rollupOptions: { output: { inlineDynamicImports: true, assetFileNames: 'chat-webview.bundle.[ext]' } }
  }
})
