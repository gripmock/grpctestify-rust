import { fileURLToPath } from 'node:url'
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import monacoEditorPluginModule from 'vite-plugin-monaco-editor'

const monacoEditorPlugin = (monacoEditorPluginModule as any).default || monacoEditorPluginModule
const languageRegistry = JSON.parse(readFileSync(new URL('./src/lib/monaco-language-registry.json', import.meta.url), 'utf8')) as {
  editorLanguageIds: string[]
  grammarIds: string[]
}
const grammarDirectory = fileURLToPath(new URL('./node_modules/monaco-editor/esm/vs/languages/definitions', import.meta.url))
const availableGrammars = readdirSync(grammarDirectory).filter(name => statSync(`${grammarDirectory}/${name}`).isDirectory())
const stubbedGrammars = availableGrammars.filter(name => !languageRegistry.grammarIds.includes(name))

const STUBBED_LANGUAGES = ['css', 'html', 'typescript']
const STUB_ID = '\0monaco-language-stub'

function dropMonacoLanguages() {
  const drop = new RegExp(`monaco-editor/esm/vs/languages/features/(${STUBBED_LANGUAGES.join('|')})/register\\.js$`)
  let dropped = 0
  const droppedGrammars = new Set<string>()
  return {
    name: 'drop-monaco-languages',
    enforce: 'pre' as const,
    async resolveId(this: any, source: string, importer: string | undefined, options: any) {
      if (source === STUB_ID) return STUB_ID
      const resolved = await this.resolve(source, importer, { ...options, skipSelf: true })
      if (resolved) {
        const id = resolved.id.replace(/\\/g, '/')
        if (drop.test(id)) {
          dropped++
          return STUB_ID
        }
        const grammar = id.match(/monaco-editor\/esm\/vs\/languages\/definitions\/([^/]+)\/register\.js$/)
        if (grammar && stubbedGrammars.includes(grammar[1])) {
          droppedGrammars.add(grammar[1])
          return STUB_ID
        }
      }
      return null
    },
    load(id: string) {
      return id === STUB_ID ? 'export {}' : null
    },
    buildEnd() {
      /* Monaco moves these paths between releases; a silent no-op would put the
         workers back and nothing would say so. */
      if (dropped < STUBBED_LANGUAGES.length) {
        throw new Error(
          `drop-monaco-languages matched ${dropped} of ${STUBBED_LANGUAGES.length} language services — ` +
          'monaco moved them, and the workers are back in the bundle',
        )
      }
      const missedGrammars = stubbedGrammars.filter(name => !droppedGrammars.has(name))
      if (missedGrammars.length > 0) {
        throw new Error(`Monaco grammar stubs did not match: ${missedGrammars.join(', ')}`)
      }
    },
  }
}

export default defineConfig({
  resolve: {
    alias: { luvo: fileURLToPath(new URL('./luvo', import.meta.url)) },
  },
  plugins: [
    react(),
    tailwindcss(),
    dropMonacoLanguages(),
    monacoEditorPlugin({
      languageWorkers: ['editorWorkerService', 'json'],
    }),
  ],
  base: '/',
  build: {
    outDir: 'dist',
    chunkSizeWarningLimit: 500,
    rollupOptions: {
      output: {
        manualChunks(id) {
          // NOTE: do NOT force monaco-editor into a single manualChunk. Doing so
          // makes rolldown host the shared __vitePreload runtime helper inside
          // that (huge) chunk, and the entry then statically imports the helper —
          // dragging all ~4MB of monaco back onto the startup path. Left alone,
          // monaco is reached only through the dynamic import() in
          // src/components/MonacoEditor.tsx, so it is code-split into async chunks
          // (editor core + per-language grammars + workers) that load on demand.
          if (id.includes('node_modules/react-dom') || id.includes('node_modules/react/')) return 'react-vendor';
          if (id.includes('node_modules/lucide-react')) return 'lucide';
          if (id.includes('node_modules/zustand')) return 'zustand';
        },
      },
    },
  },
})
