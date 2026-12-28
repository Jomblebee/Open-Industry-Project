import { readdirSync, readFileSync } from 'node:fs'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'
import { registerPackages } from '../core/parts/partRegistry'
import { rigJointsJson, type PackageManifest, type PartPackage } from '../core/parts/partPackage'
import { posableArraysJson } from '../core/rig/rigPose'
import type { SdkPart } from '../core/types'
import { buildPackage } from './buildPackage'
import { mayPose, settleIdlePose, type IdlePose } from './idlePose'
import { EngineUse, RestPoses } from './restPoses'
import { shippedBehavior } from './shippedParts.node'

const packages = readdirSync('examples/parts', { withFileTypes: true })
  .filter(d => d.isDirectory() && d.name !== '_shared')
  .map(d => buildPackage(JSON.parse(readFileSync(`examples/parts/${d.name}/rig.json`, 'utf8')) as PackageManifest, shippedBehavior(d.name)))
const engine = new RestPoses()
beforeAll(() => { registerPackages(packages) })
afterAll(() => engine.close())

let n = 0
const part = (name: string, params: SdkPart['params'] = {}, position: [number, number, number] = [0, 0, 0]): SdkPart =>
  ({ type: 'part', id: 'p' + n++, packageId: 'oip.' + name, position, rotationY: 0, params })
const pose = (name: string, params?: SdkPart['params']) => engine.pose({ part: part(name, params) })
const lit = (p: IdlePose | null) => Object.entries(p?.lamps ?? {}).filter(([, on]) => on).map(([k]) => k).sort()

describe('the pose of a stopped machine', () => {
  it('matches the pose the script itself settles to, for every shipped part', async () => {
    const rigs = packages.filter((p): p is PartPackage & { geometry: { kind: 'rig' } } =>
      p.geometry.kind === 'rig' && p.geometry.posable !== true && mayPose(p.behavior))
    expect(rigs.length).toBeGreaterThanOrEqual(15)
    const poses = await Promise.all(rigs.map(p => engine.pose({ part: part(p.id.slice(4)) })))
    rigs.forEach((p, i) => {
      const own = settleIdlePose(p.behavior, {}, 0, undefined, rigJointsJson(p.geometry), posableArraysJson(p.geometry))
      const got = poses[i]
      expect(Object.keys(got?.joints ?? {}).sort(), p.id).toEqual(Object.keys(own?.joints ?? {}).sort())
      for (const [name, at] of Object.entries(own?.joints ?? {})) expect(got!.joints[name], `${p.id} ${name}`).toBeCloseTo(at, 4)
      expect(got?.subPoses ?? {}, p.id).toEqual(own?.subPoses ?? {})
      expect(lit(got ?? null), p.id).toEqual(lit(own))
    })
  })

  it('follows the settings', async () => {
    expect((await pose('blade-stop', { active: true }))!.joints.raise).toBeGreaterThan(0.05)
    expect((await pose('blade-stop', { active: false }))!.joints.raise).toBeCloseTo(0)
    expect(lit(await pose('light-curtain'))).toEqual(['ossd'])
    expect((await pose('push-button', { emergencyStop: true, startStruck: true }))!.subPoses.cap!.position![2]).toBeCloseTo(-0.007, 6)
    expect((await pose('push-button', { momentary: false, startPressed: true }))!.subPoses.cap!.position![2]).toBeCloseTo(-0.01, 6)
  })

  it('has none for a machine the engine cannot build, and still poses the others', async () => {
    const [bad, good] = await Promise.all([engine.pose({ part: part('no-such-part') }), pose('light-curtain')])
    expect(bad).toBeNull()
    expect(lit(good)).toEqual(['ossd'])
  })
})

describe('a stopped machine a person operates', () => {
  /** frames of 1/60 s, each waiting for the engine as a slow page would */
  async function play(u: EngineUse, seconds: number): Promise<IdlePose[]> {
    const seen: IdlePose[] = []
    for (let i = 0; i < Math.round(seconds * 60); i++) {
      u.advance(1 / 60)
      await vi.waitFor(() => expect(u.idle).toBe(true), { interval: 0 })
      u.advance(0)
      seen.push(u.pose)
    }
    return seen
  }
  const depth = (p: IdlePose) => p.subPoses.cap?.position?.[2] ?? 0
  const open = async (params: SdkPart['params']) => {
    const p = part('push-button', params)
    return new EngineUse(engine, { part: p }, (await engine.pose({ part: p })) ?? { joints: {}, subPoses: {} })
  }

  it('an emergency stop is struck in and stays in, and the next press twists it out', async () => {
    const u = await open({ emergencyStop: true, enableComms: false })
    u.press()
    await play(u, 1.5)
    expect(depth(u.pose)).toBeCloseTo(-0.007, 6)
    expect(u.atRest).toBe(false)
    u.press()
    const out = await play(u, 3.4)
    expect(Math.min(...out.map(p => p.subPoses.cap?.rotation?.[2] ?? 0))).toBeLessThan(-0.5)
    expect(out.findIndex(p => depth(p) > -0.0069) / 60).toBeLessThanOrEqual(0.6)
    expect(depth(u.pose)).toBeCloseTo(0, 6)
    expect(u.atRest).toBe(true)
    u.dispose()
  })

  it('a momentary button dips, springs back, and is at rest again by itself', async () => {
    const u = await open({ momentary: true })
    u.press()
    const frames = await play(u, 2.6)
    expect(Math.min(...frames.map(depth))).toBeLessThan(-0.005)
    expect(depth(u.pose)).toBeCloseTo(0, 6)
    expect(u.atRest).toBe(true)
    u.dispose()
  })

  it('a stalled page does not fast-forward the machine', async () => {
    const p = part('blade-stop', { active: false })
    const u = new EngineUse(engine, { part: p }, (await engine.pose({ part: p }))!)
    u.press()
    u.advance(5)
    await vi.waitFor(() => expect(u.idle).toBe(true))
    u.advance(0)
    const full = (await pose('blade-stop', { active: true }))!.joints.raise!
    expect(u.pose.joints.raise).toBeGreaterThan(0)
    expect(u.pose.joints.raise).toBeLessThan(full)
    u.dispose()
  })
})
