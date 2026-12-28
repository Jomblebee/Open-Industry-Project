// The stopped-scene idle actuation preview and Use sessions of the EditorController
// (../controller.ts). Session state, never the document. The sessions and the idle-pose memo are this area's
// own state (UseSessions, held by the controller); the store, view and view scene come in as dependencies.

import type { BoxFrame } from '../../core/frame'
import { memoizeAuthoredCargoFrame } from '../../core/frame'
import { memoizeAuthoredZoneCounts } from '../../core/zoneCounts'
import { getPackage } from '../../core/parts/partRegistry'
import { isOipScript } from '../../core/parts/oipSource'
import { isCargoPackage, rigJointsJson, type PartPackage } from '../../core/parts/partPackage'
import { posableArraysJson } from '../../core/rig/rigPose'
import type { IdlePose, UseSession } from '../../sim/idlePose'
import { flexPose, idleKey, IdleUseSession, mayPose, settleIdlePose, withJointRests } from '../../sim/idlePose'
import { EngineUse, RestPoses } from '../../sim/restPoses'
import { legacyJsCompatReady, prepareLegacyJsCompat } from '../../sim/legacyJsCompat'
import type { PartInstance, SdkPart, SceneJSON } from '../../core/types'
import type { EditorStore } from '../store/store'
import type { EditorController } from '../controller'

/** How long one pass may settle legacy JavaScript rigs before it leaves the rest to the next, so the page can answer
 *  the person in between. The engine settles the others in a worker. */
const SETTLE_BUDGET_MS = 12
/** a product further than this from a machine is not in its magazine, metres */
const HOLD_REACH = 5

export type UsePart = SdkPart
export type UsePackage = PartPackage

/** The devices a stopped-scene Use is operating, and the idle actuation preview's memo. */
export class UseSessions {
  readonly engine = new RestPoses()
  private asked = new WeakMap<PartPackage, Map<string, Promise<IdlePose | null>>>()
  // the pose each rig was last given. An edited rig is rebuilt at rest, so it takes this one until the engine answers
  readonly shown = new Map<string, IdlePose>()
  pendingLegacy?: Promise<void>
  // the next pass, while rigs are still waiting for their first pose (SETTLE_BUDGET_MS)
  nextPass?: ReturnType<typeof setTimeout>
  // Devices a stopped-scene Use is operating (C in the editor, E walking - one model, pilot.ts idleUsePart): each
  // a live instance of the device (sim/idlePose UseSession) that takes the presses and is stepped
  // every frame while it moves, so a press leaves the device where a press leaves it. `key` is the (behavior +
  // params + held cargo) it was opened on: a change to it means the design changed under it, and the design wins.
  // Session state, never the document: dropped when the device is back at its authored state, on Play, on Reset
  // (the Inspector), or when its params change. It owns the rig's idle pose while it lives (refreshIdlePoses skips
  // it). Mirrored to the store as `usedIds` for the Inspector.
  readonly sessions = new Map<string, { session: UseSession; key: string }>()
  // the `usedIds` array this controller last published, so a change it did not make (loadScene clearing it) reads
  // as "drop the sessions it no longer lists"
  publishedUsedIds: readonly string[] = []
  // static idle actuation preview (refreshIdlePoses): partId → the (behavior + params + held cargo) key its rig
  // was last posed for while stopped, so a re-sync only re-settles a device whose source/params actually
  // changed (a move-drag or selection keeps the same key). Cleared on the run→stop edge so Stop re-poses fresh.
  readonly idlePoseKeys = new Map<string, string>()
  // the authored cargo the storing parts preview holding, reused while no cargo changed (a drag of anything else)
  readonly cargoFrame = memoizeAuthoredCargoFrame()
  readonly zones = memoizeAuthoredZoneCounts()
  // each part's idleKey, by part object: the key carries the whole behavior source, so rebuilding it for every rig on
  // every scene change would make an edit of one part cost every rig's source
  readonly idleKeys = new WeakMap<SdkPart, IdleEntry>()
  // Posable rigs the pose gizmo holds away from their saved idle pose (a drag, a waypoint shown): jogging, the
  // manipulator's Use. The view's gizmo holds the pose; this holds which rigs, mirrored to the store as `joggedIds`
  // for the Inspector. Session state like the sessions above: dropped on Reset, on Play, and when the saved idle
  // pose changes under it (the gizmo yields to it).
  readonly jogged = new Set<string>()
  // the `joggedIds` array last published, so a change this did not make (loadScene clearing it) reads as a drop
  publishedJoggedIds: readonly string[] = []

  /** The engine's pose for a part. Placements alike in settings, holding nothing, share one answer. */
  ask(part: SdkPart, pkg: PartPackage, near: SdkPart[], first: boolean): Promise<IdlePose | null> {
    if (near.length) return this.engine.pose({ part, near }, first)
    let poses = this.asked.get(pkg)
    if (!poses) this.asked.set(pkg, poses = new Map())
    const key = JSON.stringify(part.params ?? {})
    let pose = poses.get(key)
    if (!pose) {
      // A slider passes through many values.
      if (poses.size > 5000) poses.clear()
      poses.set(key, pose = this.engine.pose({ part }, first))
    }
    return pose
  }

  dispose(): void {
    clearTimeout(this.nextPass)
    this.engine.close()
  }
}

/** A part's idle key, with the pose it settled to. `pose` is absent until the part has settled. Settling runs the
 *  part's script, so when a package arrives the rigs it does not concern are given this pose again. */
interface IdleEntry { pkg: PartPackage; zones: string; key: string; pose?: IdlePose | null; asked?: boolean }

/** what the idle preview and the sessions read and write: the run flag + `usedIds` mirror, the rigs, the shown scene */
export type UseSessionDeps = Pick<EditorController, 'store' | 'view' | 'editTargetViewScene'>

/** The {@link idleKey} entry for a part, rebuilt only when the part, its package or what its zones hold changed */
function idleEntryOf(u: UseSessions, part: SdkPart, pkg: PartPackage, zones: Record<string, number> | undefined): IdleEntry {
  const z = zones ? JSON.stringify(zones) : ''
  const hit = u.idleKeys.get(part)
  if (hit && hit.pkg === pkg && hit.zones === z) return hit
  const entry: IdleEntry = { pkg, zones: z, key: idleKey(pkg.behavior, part.params ?? {}, zones) }
  u.idleKeys.set(part, entry)
  return entry
}

/** The products a storing part may hold, for the engine to place in it. */
function productsNear(part: SdkPart, zones: Record<string, number> | undefined, parts: readonly PartInstance[]): SdkPart[] {
  if (!zones || !Object.values(zones).some(n => n > 0)) return []
  return parts.filter((p): p is SdkPart => {
    if (p.type !== 'part' || p.id === part.id) return false
    const pkg = getPackage((p as SdkPart).packageId)
    return !!pkg && isCargoPackage(pkg) &&
      Math.hypot(p.position[0] - part.position[0], p.position[2] - part.position[2]) < HOLD_REACH
  })
}

const AT_REST: IdlePose = { joints: {}, subPoses: {} }

function show(u: UseSessions, ec: UseSessionDeps, id: string, pose: IdlePose): void {
  u.shown.set(id, pose)
  ec.view.applyIdlePose(id, pose)
}

/** Ask the engine for a rig's pose. Until it answers, the rig stands as it last did, or at its declared rests. */
function askEngine(u: UseSessions, ec: UseSessionDeps, part: SdkPart, pkg: PartPackage, entry: IdleEntry, near: SdkPart[]): void {
  const joints = pkg.geometry.kind === 'rig' ? pkg.geometry.joints : []
  const rests = (pose: IdlePose | null) => withJointRests(pose, joints, part.params ?? {})
  const before = u.shown.get(part.id)
  const until = before ?? rests(null)
  if (until) ec.view.applyIdlePose(part.id, until)
  if (entry.asked) return
  entry.asked = true
  void u.ask(part, pkg, near, !!before).then(settled => {
    const pose = entry.pose = rests(settled)
    if (ec.store.getState().running || u.sessions.has(part.id) || u.idlePoseKeys.get(part.id) !== entry.key) return
    if (pose) show(u, ec, part.id, pose)
    else if (before) show(u, ec, part.id, AT_REST)
  }).catch(error => console.warn('Could not show a resting pose', error))
}

export function refreshIdlePoses(u: UseSessions, ec: UseSessionDeps, scene: SceneJSON): void {
  clearTimeout(u.nextPass)
  u.nextPass = undefined
  if (ec.store.getState().running) return // applyBoxFrame owns the rig while running
  let spent = 0
  let waiting = false
  const live = new Set<string>()
  // what a storing part's zones hold (PartPackage.holds, a dispenser's magazine), so it previews holding its authored
  // stock. Only for parts that declare `holds`: that is the declaration that their state is what they hold, and a
  // part that merely senses in a zone (a scanner, a wrapper's station) stays on neutral input. The cargo is built
  // once per pass, only when needed; the counts are in the memo key, so Fill / Empty re-settle the part
  let cargo: BoxFrame | null = null
  const zonesOf = (part: SdkPart, pkg: PartPackage): Record<string, number> | undefined => {
    if (!pkg.holds || pkg.geometry.kind !== 'rig') return undefined
    return u.zones(part, pkg, (cargo ??= u.cargoFrame(scene.parts)))
  }
  let dropped = false
  for (const part of scene.parts) {
    if (part.type !== 'part') continue
    const pkg = getPackage((part as SdkPart).packageId)
    // sim-driven rigs only; a posable manipulator poses itself. Zero-joint rigs stay in: a push button
    // actuates via subPose + lamp, no joints at all. A rig that commands nothing settles in a few dozen
    // cheap script steps and returns null, so static rigs (fence, rack) cost ~nothing here.
    if (!pkg || pkg.geometry.kind !== 'rig' || pkg.geometry.posable === true) continue
    live.add(part.id)
    const zones = zonesOf(part as SdkPart, pkg)
    const entry = idleEntryOf(u, part as SdkPart, pkg, zones)
    const key = entry.key
    // a device a stopped Use is operating owns its pose - unless its design changed under it (an Inspector
    // edit, an undo, a peer's change), which ends the session: the design wins, and it is posed from it below
    const used = u.sessions.get(part.id)
    if (used && used.key === key) continue
    if (used) {
      dropUseSession(u, part.id)
      dropped = true
    }
    if (u.idlePoseKeys.get(part.id) === key) continue // source + params + held cargo unchanged → rig already posed
    // Only a rig that has no pose yet can wait. An edited one was just rebuilt, and would be drawn at rest.
    if (entry.pose === undefined && spent >= SETTLE_BUDGET_MS && !u.idlePoseKeys.has(part.id)) {
      waiting = true
      continue
    }
    if (isOipScript(pkg.behavior)) {
      u.idlePoseKeys.set(part.id, key)
      const params = (part as SdkPart).params ?? {}
      if (entry.pose === undefined) {
        if (!mayPose(pkg.behavior)) entry.pose = withJointRests(null, pkg.geometry.joints, params)
        else entry.pose = flexPose(pkg.behavior, params) ?? undefined
      }
      if (entry.pose) show(u, ec, part.id, entry.pose)
      else if (entry.pose === null) u.shown.delete(part.id) // nothing to pose, and the rebuilt rig is at rest
      else if (entry.pose === undefined) askEngine(u, ec, part as SdkPart, pkg, entry, productsNear(part as SdkPart, zones, scene.parts))
      continue
    }
    // A restored legacy behavior.js rig loads the JS compatibility runtime on demand.
    if (!legacyJsCompatReady()) {
      if (!u.pendingLegacy) {
        const pending = u.pendingLegacy = prepareLegacyJsCompat().then(() => {})
        void pending.then(() => {
          if (u.pendingLegacy !== pending) return
          u.pendingLegacy = undefined
          refreshIdlePoses(u, ec, ec.editTargetViewScene(ec.store.getState()))
        }, error => {
          if (u.pendingLegacy !== pending) return
          u.pendingLegacy = undefined
          console.warn('Could not load legacy JS part support for the idle pose', error)
        })
      }
      continue
    }
    u.idlePoseKeys.set(part.id, key)
    let pose = entry.pose
    if (pose === undefined) {
      const from = performance.now()
      const params = (part as SdkPart).params ?? {}
      pose = withJointRests(settleIdlePose(pkg.behavior, params, 0, zones, rigJointsJson(pkg.geometry), posableArraysJson(pkg.geometry)), pkg.geometry.joints, params)
      entry.pose = pose
      spent += performance.now() - from
    }
    if (pose) ec.view.applyIdlePose(part.id, pose) // null (nothing to actuate) → the rig stays at rest
  }
  for (const id of [...u.idlePoseKeys.keys()]) if (!live.has(id)) u.idlePoseKeys.delete(id)
  for (const id of [...u.shown.keys()]) if (!live.has(id)) u.shown.delete(id)
  for (const id of [...u.sessions.keys()]) {
    if (live.has(id)) continue
    dropUseSession(u, id)
    dropped = true
  }
  if (dropped) syncUsedIds(u, ec.store)
  if (waiting) u.nextPass = setTimeout(() => refreshIdlePoses(u, ec, ec.editTargetViewScene(ec.store.getState())))
}

export function pressIdle(u: UseSessions, ec: UseSessionDeps, part: SdkPart, pkg: PartPackage, zones: Record<string, number> | undefined, link?: string): void {
  if (pkg.geometry.kind !== 'rig') return
  const params = part.params ?? {}
  const key = idleKey(pkg.behavior, params, zones)
  const existing = u.sessions.get(part.id)
  if (existing && existing.key !== key) dropUseSession(u, part.id)
  let entry = u.sessions.get(part.id)
  if (!entry) {
    const session = isOipScript(pkg.behavior)
      ? new EngineUse(u.engine, { part, near: productsNear(part, zones, ec.editTargetViewScene(ec.store.getState()).parts) }, u.shown.get(part.id) ?? AT_REST)
      : IdleUseSession.open(pkg.behavior, params, zones, rigJointsJson(pkg.geometry), posableArraysJson(pkg.geometry))
    if (!session) return
    entry = { session, key }
    u.sessions.set(part.id, entry)
    syncUsedIds(u, ec.store)
  }
  entry.session.press(link)
}

export function resetUse(u: UseSessions, ec: UseSessionDeps, partId: string): void {
  if (!u.sessions.has(partId)) return
  dropUseSession(u, partId)
  syncUsedIds(u, ec.store)
  refreshIdlePoses(u, ec, ec.editTargetViewScene(ec.store.getState()))
}

/** end one session; its idle memo is forgotten so the next refresh re-poses it from the design */
export function dropUseSession(u: UseSessions, partId: string): void {
  const entry = u.sessions.get(partId)
  if (!entry) return
  entry.session.dispose()
  u.sessions.delete(partId)
  u.idlePoseKeys.delete(partId)
}

export function dropUseSessions(u: UseSessions, store: EditorStore): void {
  if (u.sessions.size === 0) return
  for (const id of [...u.sessions.keys()]) dropUseSession(u, id)
  syncUsedIds(u, store)
}

/** mirror the operated devices to the store (`usedIds`) when the set changed - UI state, never an edit */
export function syncUsedIds(u: UseSessions, store: EditorStore): void {
  const ids = [...u.sessions.keys()]
  const cur = store.getState().usedIds
  if (cur === u.publishedUsedIds && ids.length === cur.length && ids.every((id, i) => cur[i] === id)) return
  u.publishedUsedIds = ids
  store.setState({ usedIds: ids })
}

/** a rig gizmo gesture may have jogged this rig: track it, and publish */
export function noteJog(u: UseSessions, ec: UseSessionDeps, partId: string): void {
  u.jogged.add(partId)
  syncJoggedIds(u, ec)
}

/** forget rigs no longer jogged (a Capture into their idle pose, an undo, a rebuild), then mirror the rest to the
 *  store (`joggedIds`) when the set changed - UI state, never an edit */
export function syncJoggedIds(u: UseSessions, ec: UseSessionDeps): void {
  for (const id of [...u.jogged]) if (!ec.view.rigJogged(id)) u.jogged.delete(id)
  const ids = [...u.jogged]
  const cur = ec.store.getState().joggedIds
  if (cur === u.publishedJoggedIds && ids.length === cur.length && ids.every((id, i) => cur[i] === id)) return
  u.publishedJoggedIds = ids
  ec.store.setState({ joggedIds: ids })
}

/** put one jogged rig back at its saved idle pose (the Inspector's Reset) */
export function resetJog(u: UseSessions, ec: UseSessionDeps, partId: string): void {
  ec.view.resetRigJog(partId)
  syncJoggedIds(u, ec)
}

/** put every jogged rig back (a run starts from the design, and a replaced scene drops them) */
export function dropJogs(u: UseSessions, ec: UseSessionDeps): void {
  for (const id of u.jogged) ec.view.resetRigJog(id)
  u.jogged.clear()
  syncJoggedIds(u, ec)
}

/** Step every device a stopped Use is operating by one rendered frame, re-posing the ones that moved. A device
 *  back where its design puts it has nothing left to hold, so its session ends there. */
export function tickUseSessions(u: UseSessions, ec: UseSessionDeps, dt: number): void {
  if (u.sessions.size === 0 || ec.store.getState().running) return
  let ended = false
  for (const [id, { session }] of [...u.sessions]) {
    if (session.advance(dt)) ec.view.applyIdlePose(id, session.pose)
    if (session.atRest) {
      dropUseSession(u, id)
      ended = true
    }
  }
  if (ended) {
    syncUsedIds(u, ec.store)
    refreshIdlePoses(u, ec, ec.editTargetViewScene(ec.store.getState()))
  }
}
