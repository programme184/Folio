import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import react from '@vitejs/plugin-react'
import { defineConfig, externalizeDepsPlugin } from 'electron-vite'
import type { Plugin } from 'vite'

// PDF.js dynamically imports these exact names relative to wasmUrl.
function pdfDecoders(): Plugin {
  const files = new Map([
    'openjpeg.wasm', 'jbig2.wasm', 'qcms_bg.wasm', 'LICENSE_QCMS', 'LICENSE_PDFJS_QCMS',
    'openjpeg_nowasm_fallback.js', 'jbig2_nowasm_fallback.js',
    'LICENSE_OPENJPEG', 'LICENSE_PDFJS_OPENJPEG', 'LICENSE_JBIG2', 'LICENSE_PDFJS_JBIG2'
  ].map(name => [name, resolve(__dirname, 'node_modules/pdfjs-dist/wasm', name)]))
  return {
    name: 'folio-pdf-decoders',
    configureServer(server) {
      server.middlewares.use('/pdf-decoders', (req, res, next) => {
        const path = files.get(req.url?.slice(1) ?? '')
        if (!path) return next()
        res.setHeader('Content-Type', path.endsWith('.wasm') ? 'application/wasm' : path.endsWith('.js') ? 'text/javascript' : 'text/plain')
        res.end(readFileSync(path))
      })
    },
    generateBundle() {
      for (const [name, path] of files) {
        this.emitFile({ type: 'asset', fileName: 'pdf-decoders/' + name, source: readFileSync(path) })
      }
    }
  }
}

function copyFolioIcon(): Plugin {
  const source = resolve(__dirname, 'src/renderer/src/assets/folio-icon.png')
  return {
    name: 'copy-folio-icon',
    generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'folio-icon.png', source: readFileSync(source) })
    }
  }
}

export default defineConfig({
  main: {
    resolve: { alias: { '@shared': resolve(__dirname, 'src/shared') } },
    plugins: [externalizeDepsPlugin({ exclude: ['diff'] }), copyFolioIcon()],
    build: {
      minify: true,
      sourcemap: false,
      rollupOptions: {
        input: {
          index: resolve(__dirname, 'src/main/index.ts'),
          'tiff-preview-worker': resolve(__dirname, 'src/main/tiff-preview-worker.cjs')
        },
        external: ['electron'],
        output: {
          entryFileNames: chunk => chunk.name === 'tiff-preview-worker' ? '[name].cjs' : '[name].js'
        }
      }
    }
  },
  preload: {
    plugins: [externalizeDepsPlugin()],
    build: {
      minify: true,
      sourcemap: false,
      rollupOptions: {
        input: resolve(__dirname, 'src/preload/index.ts'),
        external: ['electron'],
        output: {
          format: 'cjs',
          entryFileNames: 'index.cjs'
        }
      }
    }
  },
  renderer: {
    root: resolve(__dirname, 'src/renderer'),
    plugins: [react(), pdfDecoders()],
    resolve: {
      alias: {
        '@': resolve(__dirname, 'src/renderer/src'),
        '@shared': resolve(__dirname, 'src/shared')
      }
    },
    build: {
      minify: true,
      sourcemap: false,
      rollupOptions: {
        input: resolve(__dirname, 'src/renderer/index.html')
      }
    }
  }
})
