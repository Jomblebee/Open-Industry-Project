import { canonicalJson } from '../core/canonicalJson'
import { sha256Hex } from '../core/sha256'
import type { SceneJSON } from '../core/types'
import { partDisplayNames } from '../core/parts/partDisplayName'
import type { PartPackage } from '../core/parts/partPackage'
import { isOipScript } from '../core/parts/oipSource'
import { catalogSignatures } from './oipCatalog.generated'

/** Only placed packages need a library. A PLC may run on an empty floor. */
export function canCompileScene(scene: SceneJSON): boolean {
  return !!scene.packages || scene.parts.every(p => p.type !== 'part')
}

/** Only placed callbacks require the script worker. A library may also
 * contain unused definitions or product descriptions. */
export function hasCallbacks(scene: SceneJSON): boolean {
  const scripts = scene.packages?.filter(pkg => !isOipScript(pkg.behavior))
  if (!scripts?.length) return false
  const ids = new Set(scripts.map(pkg => pkg.id))
  return scene.parts.some(p => p.type === 'part' && ids.has(p.packageId))
}

/** Group membership affects event ownership. Part poses are already world-space. */
export function sceneMetadata(scene: SceneJSON) {
  const parents = Object.fromEntries(scene.parts.flatMap(p => p.parent ? [[p.id, p.parent]] : []))
  const partNames = Object.fromEntries(partDisplayNames(scene.parts))
  return { partNames, ...(Object.keys(parents).length && { parents }) }
}

/** Preserve snap features that cut neighbouring decks or guards. */
export function structureSnap(snap: PartPackage['snap']) {
  const deck = snap?.surfaces?.find(s => s.kind === 'deck' && s.heightParam)
  const edgeMount = snap?.edgeMount
  const mounts = snap?.mounts?.filter(m => m.opens && m.accepts === 'conveyorGuard')
  const trim = edgeMount && (edgeMount.opens || edgeMount.lift || edgeMount.notch)
  if (deck || trim || mounts?.length) {
    return { ...(deck && { surfaces: [deck] }), ...(trim && { edgeMount }), ...(mounts?.length && { mounts }) }
  }
}

/** What the engine reads of a definition, without project provenance or the editor's render assets. */
export function packageSource(pkg: PartPackage) {
  const { id, format, behavior, params, geometry, materials, scriptLinks, interactive, useParam, useLinks, unit,
    conveyor, ports, commsParam, holds, cargo, assembly } = pkg
  return {
    id, format, behavior: behavior.replace(/\r\n/g, '\n'), params, geometry, materials, scriptLinks, interactive, useParam,
    useLinks, unit, conveyor, ports, commsParam, holds, cargo, assembly, snap: structureSnap(pkg.snap),
  }
}

export function sourceSignature(source: ReturnType<typeof packageSource>): string {
  return sha256Hex(canonicalJson(source))
}

/** Identify the live definitions, including script source. No part code runs here. */
export function nativeScene(scene: SceneJSON, includeSources = false) {
  const sources: object[] = []
  // A save during a run can send the script alone. Rust fills in the rest from here.
  const library: object[] = []
  const packages = (scene.packages ?? []).map(pkg => {
    const source = packageSource(pkg)
    const signature = sourceSignature(source)
    if (includeSources && isOipScript(pkg.behavior)) {
      if (catalogSignatures.has(signature)) library.push(source)
      else sources.push({ ...source, name: pkg.name })
    }
    return { id: pkg.id, signature }
  })
  return { version: scene.version, parts: scene.parts, packages, ...(sources.length ? { sources } : {}), ...(library.length ? { library } : {}) }
}
