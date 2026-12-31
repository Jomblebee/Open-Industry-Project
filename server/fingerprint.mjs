// A short hash of the server's code: the modules index.mjs loads and the package versions in the lockfile.
// /healthz reports it, and scripts/check-collab-deployed.mjs compares it with the repository's.
//
// It follows the imports and does not list the folder, because deploy.sh unpacks over the old files and leaves a
// deleted module behind.
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

export function serverFingerprint(dir = import.meta.dirname) {
  // A checkout with other line endings is the same code.
  const read = (name) => readFileSync(join(dir, name), 'utf8').replaceAll('\r\n', '\n')
  const texts = new Map([['package-lock.json', read('package-lock.json')]])
  const add = (name) => {
    if (texts.has(name)) return
    const text = read(name)
    texts.set(name, text)
    for (const [, next] of text.matchAll(/^(?:import|export|\})[^'"\n]*['"]\.\/([\w.-]+\.mjs)['"]/gm)) add(next)
  }
  add('index.mjs')
  const hash = createHash('sha256')
  for (const name of [...texts.keys()].sort()) hash.update(JSON.stringify([name, texts.get(name)]))
  return hash.digest('hex').slice(0, 16)
}
