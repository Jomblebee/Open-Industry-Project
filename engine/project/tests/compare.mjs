// Compare complete documents after the SDK resolves defaults and built-ins on each path.
import { deepStrictEqual } from 'node:assert'
import { readFileSync } from 'node:fs'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { declareBuiltIns } from '../../../scripts/lib/builtIns.mjs'

const projects = JSON.parse(readFileSync(0, 'utf8'))
const vite = await createServer()

try {
  await lockDownForParts(vite)
  const { packages: builtIns } = await declareBuiltIns(vite)
  const { loadProject } = await vite.ssrLoadModule('/scripts/bench-sim/loadProject.ts')
  const { buildPackage } = await vite.ssrLoadModule('/src/sim/buildPackage.ts')
  const { validateProject } = await vite.ssrLoadModule('/src/core/project/project.ts')
  for (const [path, raw] of projects) {
    const expected = await loadProject(path, builtIns)
    const packages = raw.packages?.map(pkg => {
      if (pkg.format !== undefined) return pkg
      const { behavior, ...manifest } = pkg
      return buildPackage(manifest, behavior)
    })
    const result = validateProject({ ...raw, packages })
    if (!result.ok) throw new Error(result.errors.join('\n'))
    deepStrictEqual(result.project, expected, path)
  }
} finally {
  await vite.close()
}
