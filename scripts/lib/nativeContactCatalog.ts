import { readFileSync } from 'node:fs'
import { canonicalJson } from '../../src/core/canonicalJson'
import { sha256Hex } from '../../src/core/sha256'
import { manifestOfPackage, type PartPackage } from '../../src/core/parts/partPackage'
import { instantiatePartScript, resolvePartParams } from '../../src/core/parts/partScript'
import { isOipScript } from '../../src/core/parts/oipSource'
import { compileScript } from '../../src/core/parts/oipBackend'
import type { DrawProgram } from '../../src/core/geometry/procedural'
import { compiledDrawings } from '../../src/core/parts/oipBuiltins.generated'
import { oipDeclaration } from '../../src/core/parts/oipCompiler'
import { SCENE_VERSION, type SceneJSON } from '../../src/core/types'
import { mayCompile } from '../../src/sim/beltProject'
import { nativeScene, packageSource, structureSnap } from '../../src/sim/nativeScene'
import { signature } from '../../src/sim/physicsSignature'
import { openWorld } from '../../src/sim/worldModule'

// The contact templates contain geometry. The Rust component binder can
// change a device's controls without replacing that geometry.
function drawingBinding(pkg: PartPackage) {
  if (pkg.geometry.kind !== 'drawn' || pkg.conveyor || !isOipScript(pkg.behavior)) return
  const { draw } = JSON.parse(compileScript(pkg.behavior)) as { draw?: DrawProgram }
  if (!draw) return
  // A visual-only mesh has no placement work in either solver.
  return draw.meshes.some(mesh => mesh.collision) ? draw : false
}

// A project's part can name a catalog drawing. Rust needs its solids and its lamps.
function namedDrawing(pkg: PartPackage) {
  const name = pkg.id.slice(pkg.id.indexOf('.') + 1).replace(/-(.)/g, (_, letter: string) => letter.toUpperCase())
  if (!Object.hasOwn(compiledDrawings, name)) return
  const { draw } = JSON.parse(compiledDrawings[name]!) as { draw?: DrawProgram }
  if (draw?.meshes.some(mesh => mesh.collision)) return { name, draw }
  const meshes = draw?.meshes.flatMap(({ lamps }) => lamps ? [{ lamps }] : [])
  return meshes?.length ? { name, draw: { meshes } } : undefined
}

function deviceBinding(pkg: PartPackage) {
  if (!isOipScript(pkg.behavior)) return
  const { def } = instantiatePartScript(pkg.behavior)
  if (!def?.components) return
  const script = oipDeclaration(def)
  const params = Object.fromEntries(Object.entries(pkg.params).map(([key, spec]) =>
    [key, { type: spec.type, dir: spec.dir, stType: spec.stType, length: spec.length }]))
  const geometry = JSON.stringify(pkg.geometry)
  const fields = new Set<string>()
  function collect(value: unknown) {
    if (!value || typeof value !== 'object') return
    for (const [key, v] of Object.entries(value)) {
      if (typeof v === 'object') collect(v)
      else if ((key.endsWith('Param') || key === 'runFrom') && typeof v === 'string' && !geometry.includes(JSON.stringify(v))) fields.add(v)
    }
  }
  collect(def.components)
  return { fields: [...fields], params, components: def.components, joints: def.joints, lamps: def.lamps,
    grippers: def.grippers, program: script?.program, bindings: script?.bindings }
}

// A setting of these machines can change the authored rig, so the engine
// rebuilds it. Their deck, magazine, reader or servo bindings stay in the row.
function motionRig(pkg: PartPackage) {
  if (pkg.geometry.kind !== 'rig') return
  switch (pkg.id) {
    case 'oip.agv':
    case 'oip.barcode-scanner':
    case 'oip.chain-transfer':
    case 'oip.pallet-dispenser':
    case 'oip.turntable-conveyor':
    case 'oip.flex-conveyor':
    case 'oip.gantry':
    case 'oip.stretch-wrapper':
    case 'oip.vision-camera':
      return pkg.geometry
  }
}

// Revisions of a built-in that run exactly as the current one does with its new
// settings at their defaults. A project's unchanged copy keeps the stock layout.
const EARLIER: Record<string, string[]> = {
  'oip.box-spawner': ['14536-1u61owdpckk'], // before the placement settings
}

function earlierPackages(id: string) {
  return EARLIER[id]?.map(file => JSON.parse(readFileSync('test-corpus/parts/' + id + '/' + file + '.json', 'utf8')) as PartPackage)
}

/** The source of a package as a project folder stores it, without derived script links or metadata. */
function authoredDigest(pkg: PartPackage) {
  const { id, geometry, materials, conveyor, commsParam, holds, cargo, assembly, ports } = manifestOfPackage(pkg)
  return sha256Hex(canonicalJson({ id, geometry, materials, conveyor, ports, commsParam, snap: structureSnap(pkg.snap),
    holds, cargo, assembly, behavior: pkg.behavior.replace(/\r\n/g, '\n') }))
}

interface CompiledRow { id: string; parts: { kind?: string }[]; cargo: { stock: unknown[] }; poses: number[][]
  layout: object; ends: number[][]; ports: Record<string, string[]> }
interface LaneRow { id: string; [key: string]: unknown }

/** The engine compiles every built-in from its source, as it compiles a project's own part. */
async function compileBuiltIns(packages: PartPackage[]) {
  let reply: { type: string; binding?: { recipes: LaneRow[]; contact: CompiledRow[]; groundFriction: number; groundHalf: number } } | undefined
  const world = await openWorld(packet => {
    const size = new DataView(packet.buffer, packet.byteOffset).getUint32(0, true)
    reply = JSON.parse(new TextDecoder().decode(packet.subarray(4, 4 + size)))
  })
  world.send({ type: 'catalog', packages: packages.map(packageSource) })
  if (!reply?.binding) throw Error('The engine did not compile the built-in parts')
  return reply.binding
}

// The catalog stores local geometry and port references, never simulated
// state or recorded motion.
export async function worldCatalog(packages: PartPackage[]) {
  const scene: SceneJSON = { version: SCENE_VERSION, parts: [], packages }
  const identities = nativeScene(scene).packages
  const { recipes, contact, ...ground } = await compileBuiltIns(packages)
  const rows = packages.map((pkg, index) => {
    const { ports: found, ends, id: _, ...row } = contact[index]!
    const defaults = resolvePartParams(pkg.params, {})
    const stand = Object.entries(pkg.params).find(([, spec]) => spec.rest === 'surfaceBelow')
    const tagFields = Object.entries(pkg.params).flatMap(([param, spec]) => spec.type === 'tag' ? [{ ...spec, param }] : [])
    const device = deviceBinding(pkg)
    const ports = Object.fromEntries(Object.entries(found).filter(([name]) => !device?.fields.includes(name)))
    const { commsParam } = manifestOfPackage(pkg)
    const snap = structureSnap(pkg.snap)
    const authored = authoredDigest(pkg)
    const earlier = earlierPackages(pkg.id)?.map(authoredDigest)
    // Shape overrides change both the contact bodies and the links carrying
    // them. Send the authored rig to the same binder as project-local parts.
    const rig = pkg.geometry.kind === 'rig' && !pkg.conveyor && !row.cargo.stock.length &&
      (row.parts[0]?.kind === 'passive' || device) &&
      !pkg.geometry.links.some(link => link.conveys || link.zone?.counts === 'overlap')
    return { ...identities[index], name: pkg.name, authored, earlier, defaults,
      stand: stand && { param: stand[0], min: stand[1].min }, ports, tagFields, commsParam, device, ends, snap,
      motionRig: motionRig(pkg),
      drawing: namedDrawing(pkg),
      draw: row.parts[0]?.kind === 'passive' ? drawingBinding(pkg) : undefined,
      geometry: rig ? pkg.geometry : undefined, mayGuide: mayCompile([signature(pkg)]), ...row }
  })
  const lanes = recipes.map(recipe => {
    const { signature, defaults } = rows.find(row => row.id === recipe.id)!
    return { ...recipe, signature, defaults }
  })
  return { recipes: lanes, ...ground, contact: rows }
}
