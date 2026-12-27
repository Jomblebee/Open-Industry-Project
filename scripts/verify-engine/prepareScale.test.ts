// How long the fast simulation takes to prepare a large scene, on a synthetic layout of many part types.
// `npx vitest run --config scripts/verify-engine/vitest.config.mjs scripts/verify-engine/prepareScale.test.ts`
// prints the time of both doors: the page's Play (the world's `compile`) and a project's tests (`openWebProject`).
// PREPARE_SCALE=250,1000,2500 picks the sizes. The check is on growth: ten times the parts must not cost much more than
// ten times the time, which a scan of every part's list per part (quadratic) breaks.
import { expect, it } from 'vitest'
import { PROJECT_VERSION, type ProjectJSON } from '../../src/core/project/project'
import { isOipScript } from '../../src/core/parts/oipSource'
import type { PartPackage } from '../../src/core/parts/partPackage'
import { emptyScene } from '../../src/core/scene/scene'
import type { PartInstance, SceneJSON } from '../../src/core/types'
import { bundledPackagesFromData } from '../../src/editor/parts/bundledPackageData'
import { linked } from '../../src/sim/fixtures/linkedWorld'
import { openWebProject } from '../../src/sim/webProject'

// built-ins the world compiles itself under another id (a belt conveyor so renamed needs the page's binder)
const KINDS = ['oip.roller-conveyor', 'oip.diffuse-sensor', 'oip.laser-sensor', 'oip.guard-rail', 'oip.platform', 'oip.fence',
  'oip.stack-light', 'oip.push-button', 'oip.box-spawner', 'oip.despawner']
const VARIANTS = 17 // ten kinds of 17 variants each: 170 part types

/** `parts` parts of `kinds × VARIANTS` part types, on a grid. A variant is a built-in with its own id and a different
 *  script text, so the world compiles it as a type of its own, as it does a project's own parts. */
export function largeScene(parts: number, catalog: readonly PartPackage[] = bundledPackagesFromData()): SceneJSON {
  const packages: PartPackage[] = []
  for (const id of KINDS) {
    const pkg = catalog.find(p => p.id === id)
    if (!pkg || !isOipScript(pkg.behavior)) throw Error(`no OIP Script built-in ${id}`)
    for (let v = 0; v < VARIANTS; v++) packages.push({ ...structuredClone(pkg), id: `synth.${id.slice(4)}-${v}`, behavior: `${pkg.behavior}\n// variant ${v}\n` })
  }
  const placed: PartInstance[] = []
  const perRow = Math.ceil(Math.sqrt(parts))
  for (let i = 0; i < parts; i++) {
    const pkg = packages[i % packages.length]!
    const params: Record<string, unknown> = {}
    for (const [key, spec] of Object.entries(pkg.params ?? {})) {
      if (!spec) continue
      if (spec.type === 'tag') params[key] = `P${i}_${key}`
      else if ('default' in spec) params[key] = spec.default
    }
    if (pkg.commsParam) params[pkg.commsParam] = true
    placed.push({ id: `p${i}`, type: 'part', packageId: pkg.id, name: `P${i}`, position: [(i % perRow) * 4, 0.5, Math.floor(i / perRow) * 3],
      rotationY: 0, params } as PartInstance)
  }
  return { ...emptyScene(), parts: placed, packages }
}

const sizes = (process.env.PREPARE_SCALE ?? '250,2500').split(',').map(Number)

it('prepares a large scene of many part types in time that grows with its size, not its square', async () => {
  const catalog = bundledPackagesFromData()
  const rows: { parts: number; playMs: number; testsMs: number }[] = []
  for (const parts of sizes) {
    const scene = largeScene(parts, catalog)
    let t = performance.now()
    const run = await linked(scene)
    const playMs = performance.now() - t
    expect(run.legacy).toEqual([]) // nothing was handed to the script host
    const project: ProjectJSON = { version: PROJECT_VERSION, name: 'Large', scene, packages: scene.packages,
      tests: [{ name: 'runs', duration: 0.1, checks: [{ always: true, min: 0, probe: { count: { zone: { min: [-1e4, -100, -1e4], max: [1e4, 100, 1e4] } } } }] }] }
    t = performance.now()
    const web = await openWebProject(new TextEncoder().encode(JSON.stringify(project)))
    const testsMs = performance.now() - t
    expect(web.summary).toMatchObject({ parts })
    rows.push({ parts, playMs: Math.round(playMs), testsMs: Math.round(testsMs) })
    console.log(`${parts} parts of ${KINDS.length * VARIANTS} types: Play prepares in ${Math.round(playMs)} ms, a project's tests open in ${Math.round(testsMs)} ms`)
  }
  const [small, large] = [rows[0]!, rows.at(-1)!]
  const growth = large.parts / small.parts
  if (growth >= 4) {
    // twice the linear growth allows for a busy machine and the fixed start; a quadratic step is `growth` times over
    expect(large.playMs).toBeLessThan(small.playMs * growth * 2)
    expect(large.testsMs).toBeLessThan(small.testsMs * growth * 2)
  }
}, 600_000)
