import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { clearPackages, registerPackage } from '../../core/parts/partRegistry'
import type { PartPackage } from '../../core/parts/partPackage'
import type { SceneJSON, SdkPart } from '../../core/types'
import { buildPackage, type PackageManifest } from '../../sim/buildPackage'
import type { IdlePose } from '../../sim/idlePose'
import { refreshIdlePoses, UseSessions } from './useSessions'
import type { UseSessionDeps } from './useSessions'

const blade = (id: string, stroke: number): PartPackage => buildPackage({
  id,
  name: id,
  geometry: {
    kind: 'rig',
    links: [
      { name: 'base', offset: [0, 0, 0], shape: { kind: 'box', size: [0.2, 0.1, 0.2] } },
      { name: 'blade', parent: 'base', joint: 'raise', offset: [0, 0, 0], shape: { kind: 'box', size: [0.1, 0.1, 0.1] } },
    ],
    joints: [{ name: 'raise', link: 'blade', type: 'prismatic', axis: [0, 1, 0], min: 0, max: 1 }],
  },
} as unknown as PackageManifest, `oip Blade {
  input raise: bool = "Cmd";
  param active: bool = false;
  component jointActuator { joint: "raise", tagParam: "raise", activeParam: "active", travelSeconds: 0.15, stroke: ${stroke} };
}`)

const part = (id: string, packageId: string, active: boolean) =>
  ({ id, type: 'part', packageId, params: { active }, position: [0, 0, 0], rotationY: 0 }) as unknown as SdkPart

/** a script the page settles itself, as it does for parts saved before OIP Script */
const legacyBlade = (id: string, stroke: number): PartPackage => ({
  ...blade(id, stroke),
  behavior: `definePart({ joints: ['raise'], params: { active: { type: 'boolean', default: false } },
    step(ctx) { ctx.joints.raise = ctx.params.active ? ${stroke} : 0 } })`,
})

describe('idle poses when a package arrives', () => {
  beforeEach(clearPackages)
  afterEach(() => { vi.restoreAllMocks() })

  it('gives every rig its pose again, and settles only the ones whose package or params changed', async () => {
    registerPackage(blade('t.kept', 0.1))
    registerPackage(blade('t.changed', 0.1))
    const kept = part('a', 't.kept', true), changed = part('b', 't.changed', true)
    const applyIdlePose = vi.fn()
    const ec = { store: { getState: () => ({ running: false }) }, view: { applyIdlePose } } as unknown as UseSessionDeps
    const u = new UseSessions()
    const refresh = async (...parts: SdkPart[]) => {
      applyIdlePose.mockClear()
      u.idlePoseKeys.clear() // as the controller does when a package changes
      refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
      await vi.waitFor(() => expect(parts.every(p => u.idleKeys.get(p)!.pose !== undefined)).toBe(true), 20_000)
      return new Map(applyIdlePose.mock.calls.map(([id, pose]) => [id as string, pose as { joints: { raise: number } }]))
    }
    const first = await refresh(kept, changed)
    expect(first.get('a')!.joints.raise).toBeCloseTo(0.1, 5)

    registerPackage(blade('t.changed', 0.3))
    const second = await refresh(kept, changed)
    expect(second.get('a')).toBe(first.get('a')) // the same object: it was not settled again
    expect(second.get('b')!.joints.raise).toBeCloseTo(0.3, 5)

    expect((await refresh(part('a', 't.kept', false), changed)).get('a')?.joints.raise ?? 0).toBeCloseTo(0, 5)
    u.dispose()
  }, 30_000)

  it('keeps an edited rig as it stood until the engine answers, and drops an answer the next edit outdated', async () => {
    registerPackage(blade('t.blade', 0.1))
    const posed: number[] = []
    const ec = {
      store: { getState: () => ({ running: false }) },
      view: { applyIdlePose: (_: string, pose: IdlePose) => posed.push(pose.joints.raise!) },
    } as unknown as UseSessionDeps
    const u = new UseSessions()
    const answers: ((raise: number) => void)[] = []
    vi.spyOn(u.engine, 'pose').mockImplementation(() => new Promise(done => {
      answers.push(raise => done({ joints: { raise }, subPoses: {} }))
    }))
    const edit = (params: object) =>
      refreshIdlePoses(u, ec, { parts: [{ ...part('a', 't.blade', true), params }] } as unknown as SceneJSON)
    const settle = () => new Promise(done => setTimeout(done))
    edit({ active: true })
    answers[0]!(0.1)
    await settle()
    edit({ active: true, n: 1 })
    edit({ active: true, n: 2 })
    expect(posed).toEqual([0.1, 0.1, 0.1])
    answers[1]!(0.5)
    await settle()
    expect(posed).toHaveLength(3)
    answers[2]!(0.2)
    await settle()
    expect(posed.at(-1)).toBe(0.2)
  })

  it('asks once for machines that are alike', () => {
    registerPackage(blade('t.many', 0.1))
    const u = new UseSessions()
    const pose = vi.spyOn(u.engine, 'pose').mockReturnValue(new Promise(() => {}))
    const ec = { store: { getState: () => ({ running: false }) }, view: { applyIdlePose() {} } } as unknown as UseSessionDeps
    const parts = Array.from({ length: 50 }, (_, i) => part('p' + i, 't.many', i % 2 === 0))
    refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
    expect(pose).toHaveBeenCalledTimes(2)
  })

  it('poses a large scene of legacy parts over several passes, and an edited rig at once', async () => {
    registerPackage(legacyBlade('t.many', 0.1))
    let now = 0
    vi.spyOn(performance, 'now').mockImplementation(() => (now += 5)) // each rig takes 5 ms to settle
    const posed: string[] = []
    let parts = Array.from({ length: 10 }, (_, i) => part('p' + i, 't.many', true))
    const ec = {
      store: { getState: () => ({ running: false }) },
      view: { applyIdlePose: (id: string) => posed.push(id) },
      editTargetViewScene: () => ({ parts }),
    } as unknown as UseSessionDeps
    const u = new UseSessions()
    refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
    expect(posed).toEqual(['p0', 'p1', 'p2'])

    // rigs edited together are all posed in the pass that rebuilt them, however long that takes
    posed.length = 0
    registerPackage(legacyBlade('t.many', 0.3))
    parts = parts.map(p => ({ ...p }))
    refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
    expect(posed).toEqual(['p0', 'p1', 'p2'])

    await vi.waitFor(() => expect(u.nextPass).toBeUndefined())
    expect(posed).toEqual(parts.map(p => p.id)) // every rig, once
  })
})
