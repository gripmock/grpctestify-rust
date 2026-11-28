import { readFile, readdir, stat } from 'node:fs/promises'

const root = new URL('../dist/', import.meta.url)
const recorded = JSON.parse(await readFile(new URL('../dist-size.json', import.meta.url), 'utf8'))

async function directorySize(path) {
  let bytes = 0
  for (const entry of await readdir(path, { withFileTypes: true })) {
    const child = new URL(`${encodeURIComponent(entry.name)}${entry.isDirectory() ? '/' : ''}`, path)
    bytes += entry.isDirectory() ? await directorySize(child) : (await stat(child)).size
  }
  return bytes
}

const bytes = await directorySize(root)
console.log(`web/dist: ${(bytes / 1_000_000).toFixed(2)} MB (${bytes} bytes); recorded ${(recorded.sizeBytes / 1_000_000).toFixed(2)} MB; ceiling ${(recorded.ceilingBytes / 1_000_000).toFixed(2)} MB`)
if (bytes > recorded.ceilingBytes) process.exitCode = 1
