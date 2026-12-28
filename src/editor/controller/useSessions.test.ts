import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { clearPackages, registerPackage } from '../../core/parts/partRegistry'
import type { PartPackage } from '../../core/parts/partPackage'
import type { SceneJSON, SdkPart } from '../../core/types'
import { refreshIdlePoses, UseSessions } from './useSessions'
import type { UseSessionDeps } from './useSessions'

const blade = (id: string, stroke: number): PartPackage => ({
  id,
  name: id,
  behavior: `oip Blade {
  input raise: bool = "Cmd";
  param active: bool = false;
  component jointActuator { joint: "raise", tagParam: "raise", activeParam: "active", travelSeconds: 0.15, stroke: ${stroke} };
}`,
  geometry: {
    kind: 'rig',
    links: [{ name: 'base' }, { name: 'blade', parent: 'base', joint: 'raise' }],
    joints: [{ name: 'raise', type: 'prismatic', axis: [0, 1, 0], min: 0, max: 1 }],
  },
} as unknown as PartPackage)

const part = (id: string, packageId: string, active: boolean) =>
  ({ id, type: 'part', packageId, params: { active }, position: [0, 0, 0], rotation: [0, 0, 0] }) as unknown as SdkPart

describe('idle poses when a package arrives', () => {
  beforeEach(clearPackages)
  afterEach(() => { vi.restoreAllMocks() })

  it('gives every rig its pose again, and settles only the ones whose package or params changed', () => {
    registerPackage(blade('t.kept', 0.1))
    registerPackage(blade('t.changed', 0.1))
    const kept = part('a', 't.kept', true), changed = part('b', 't.changed', true)
    const applyIdlePose = vi.fn()
    const ec = { store: { getState: () => ({ running: false }) }, view: { applyIdlePose } } as unknown as UseSessionDeps
    const u = new UseSessions()
    const refresh = (...parts: SdkPart[]) => {
      applyIdlePose.mockClear()
      u.idlePoseKeys.clear() // as the controller does when a package changes
      refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
      return new Map(applyIdlePose.mock.calls.map(([id, pose]) => [id as string, pose as { joints: { raise: number } }]))
    }
    const first = refresh(kept, changed)
    expect(first.get('a')!.joints.raise).toBeCloseTo(0.1, 5)

    registerPackage(blade('t.changed', 0.3))
    const second = refresh(kept, changed)
    expect(second.get('a')).toBe(first.get('a')) // the same object: it was not settled again
    expect(second.get('b')!.joints.raise).toBeCloseTo(0.3, 5)

    expect(refresh(part('a', 't.kept', false), changed).get('a')?.joints.raise ?? 0).toBeCloseTo(0, 5)
  })

  it('poses a large scene over several passes, and an edited rig at once', async () => {
    registerPackage(blade('t.many', 0.1))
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
    registerPackage(blade('t.many', 0.3))
    parts = parts.map(p => ({ ...p }))
    refreshIdlePoses(u, ec, { parts } as unknown as SceneJSON)
    expect(posed).toEqual(['p0', 'p1', 'p2'])

    await vi.waitFor(() => expect(u.nextPass).toBeUndefined())
    expect(posed).toEqual(parts.map(p => p.id)) // every rig, once
  })
})
