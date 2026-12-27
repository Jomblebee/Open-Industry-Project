import { describe, expect, it } from 'vitest'
import type { Vec3 } from '../../core/rig/rigPose'
import { aboveFloor, clearEye, type ObstacleCast } from './clearView'

/** A closed room's walls, floor and ceiling as six thin planes: the distance to the first one along a ray. */
function room(min: Vec3, max: Vec3): ObstacleCast {
  return (o, d, far) => {
    let best: number | null = null
    for (let axis = 0; axis < 3; axis++) {
      if (Math.abs(d[axis]!) < 1e-12) continue
      for (const plane of [min[axis]!, max[axis]!]) {
        const t = (plane - o[axis]!) / d[axis]!
        if (t <= 1e-9 || t > far) continue
        const p = [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
        const inside = [0, 1, 2].every((a) => a === axis || (p[a]! >= min[a]! - 1e-9 && p[a]! <= max[a]! + 1e-9))
        if (inside && (best === null || t < best)) best = t
      }
    }
    return best
  }
}

/** the first hit of several casts */
const both = (...casts: ObstacleCast[]): ObstacleCast => (o, d, far) => {
  let best: number | null = null
  for (const c of casts) {
    const t = c(o, d, far)
    if (t !== null && (best === null || t < best)) best = t
  }
  return best
}

const inBox = (p: Vec3, min: Vec3, max: Vec3) => p.every((v, i) => v > min[i]! && v < max[i]!)
const points = (c: Vec3, h: number): Vec3[] => [c, ...[-1, 1].flatMap((x) => [-1, 1].flatMap((y) => [-1, 1].map((z): Vec3 => [c[0] + x * h, c[1] + y * h, c[2] + z * h])))]
const clearFrom = (eye: Vec3, at: readonly Vec3[], cast: ObstacleCast) =>
  at.every((p) => {
    const v: Vec3 = [eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]]
    const len = Math.hypot(...v)
    return cast(p, [v[0] / len, v[1] / len, v[2] / len], len) === null
  })

describe('clearEye (framing that does not end behind a wall)', () => {
  it('a part boxed in on all sides, framed from outside, is seen from inside the box with nothing in between', () => {
    const min: Vec3 = [-5, 0, -5]
    const max: Vec3 = [5, 4, 5]
    const cast = room(min, max)
    const at = points([0, 1, 0], 0.3)
    const outside: Vec3 = [12, 10, 12]
    expect(clearFrom(outside, at, cast)).toBe(false)
    const eye = clearEye({ center: [0, 1, 0], points: at, eye: outside, fit: 20, minDist: 1.5, cast })
    expect(inBox(eye, min, max)).toBe(true)
    expect(clearFrom(eye, at, cast)).toBe(true)
    // from the side the camera was on
    expect(eye[0]).toBeCloseTo(eye[2], 6)
    expect(eye[0]).toBeGreaterThan(0)
  })

  it('too close along its own ray, it looks from a side, a little from above, where it fits', () => {
    // a low corridor along x: from straight above the ceiling is 1 m over the part, too close to frame it
    const min: Vec3 = [-20, 0, -1]
    const max: Vec3 = [20, 2, 1]
    const cast = room(min, max)
    const at = points([0, 1, 0], 0.2)
    const eye = clearEye({ center: [0, 1, 0], points: at, eye: [0.2, 30, 0.5], fit: 6, minDist: 2, cast })
    expect(inBox(eye, min, max)).toBe(true)
    expect(clearFrom(eye, at, cast)).toBe(true)
    expect(Math.hypot(eye[0], eye[1] - 1, eye[2])).toBeGreaterThanOrEqual(2)
    expect(Math.abs(eye[0])).toBeGreaterThan(Math.abs(eye[2])) // down the corridor, not into its side walls
  })

  it('a part under a mezzanine deck is seen from under the deck, from outside the building and from the floor above', () => {
    const hall = room([-30, 0, -30], [30, 9, 30])
    const deck = room([-10, 3, -10], [10, 3.2, 10])
    const cast = both(hall, deck)
    const at = points([0, 0.5, 0], 0.3)
    for (const start of [[40, 45, 40], [3, 6, 2]] as Vec3[]) {
      expect(clearFrom(start, at, cast)).toBe(false)
      const eye = clearEye({ center: [0, 0.5, 0], points: at, eye: start, fit: 8, minDist: 1.5, cast })
      expect(eye[1]).toBeLessThan(3)
      expect(clearFrom(eye, at, cast)).toBe(true)
      expect(Math.hypot(eye[0], eye[1] - 0.5, eye[2])).toBeGreaterThanOrEqual(1.5)
      // on the side the camera came from
      expect(eye[0]).toBeGreaterThan(0)
    }
  })

  it('stands beside the part when no angle is free, never inside it', () => {
    // a cage of steel around a drive, with a deck just above: every view the part fits in is blocked
    const center: Vec3 = [0, 1, 0]
    const at = points(center, 0.3)
    const cage = both(room([-1.6, 0, -1.6], [1.6, 2, 1.6]), room([-30, 0, -30], [30, 9, 30]))
    const eye = clearEye({ center, points: at, eye: [12, 8, 12], fit: 8, minDist: 3, inside: 0.52, cast: cage })
    const dist = Math.hypot(eye[0] - center[0], eye[1] - center[1], eye[2] - center[2])
    expect(dist).toBeGreaterThanOrEqual(0.52)
    expect(inBox(eye, [-1.6, 0, -1.6], [1.6, 2, 1.6])).toBe(true)
    expect(clearFrom(eye, at, cage)).toBe(true)
  })

  it('a part a beam runs through is framed from outside it, not from inside it', () => {
    // a drive hanging from a beam that passes through its lower corners, under a deck, in a cage of steel
    const center: Vec3 = [0, 1, 0]
    const at = points(center, 0.3)
    const beam = room([-3, 0.6, -0.4], [3, 0.75, 0.4])
    const cage = room([-2.5, 0, -2.5], [2.5, 2, 2.5])
    const cast = both(beam, cage, room([-30, 0, -30], [30, 9, 30]))
    const eye = clearEye({ center, points: at, eye: [12, 8, 12], fit: 8, minDist: 3, inside: 0.52, cast })
    const dist = Math.hypot(eye[0] - center[0], eye[1] - center[1], eye[2] - center[2])
    expect(dist).toBeGreaterThanOrEqual(0.52)
    expect(inBox(eye, [-2.5, 0, -2.5], [2.5, 2, 2.5])).toBe(true)
    // the centre and the top of the part are in sight
    expect(clearFrom(eye, [center, [0.3, 1.3, 0.3], [-0.3, 1.3, -0.3]], cast)).toBe(true)
  })

  it('a drive mounted under a belt is seen from below the belt', () => {
    // a wide curved belt's surface is just above the drive's centre, under a hall roof, with a post beside it
    const center: Vec3 = [0, 2.6, 0]
    const at = points(center, 0.2)
    const belt = room([-20, 2.62, -20], [20, 2.7, 20])
    const cast = both(belt, room([-1.2, 0, 0.8], [-1, 2.62, 1]), room([-30, 0, -30], [30, 9, 30]))
    const eye = clearEye({ center, points: at, eye: [10, 8, 10], fit: 6, minDist: 1.5, inside: 0.35, cast })
    expect(eye[1]).toBeLessThan(2.62)
    expect(Math.hypot(eye[0] - center[0], eye[1] - center[1], eye[2] - center[2])).toBeGreaterThanOrEqual(1.5)
    expect(clearFrom(eye, [center], cast)).toBe(true)
  })

  it('in a cupboard smaller than the part, it stands as far from the part as there is room', () => {
    const cast = room([-0.6, 0, -0.6], [0.6, 1.2, 0.6])
    const eye = clearEye({ center: [0, 0.5, 0], points: points([0, 0.5, 0], 0.3), eye: [6, 6, 6], fit: 8, minDist: 3, inside: 0.52, cast })
    expect(inBox(eye, [-0.6, 0, -0.6], [0.6, 1.2, 0.6])).toBe(true)
    expect(Math.hypot(eye[0], eye[1] - 0.5, eye[2])).toBeGreaterThan(0.1)
  })

  it('keeps the usual framing when a neighbour hides only a corner of the part', () => {
    // a small bracket in front of the part covers the lines from its top right corners to the camera
    const post = room([0.2, 1.2, 2], [0.32, 1.32, 2.1])
    const at = points([0, 1, 0], 0.3)
    const eye: Vec3 = [0, 1, 10]
    expect(clearFrom(eye, at, post)).toBe(false)
    expect(clearEye({ center: [0, 1, 0], points: at, eye, fit: 5, minDist: 1.5, cast: post })).toBe(eye)
  })

  it('changes nothing when the first framing already sees the part', () => {
    const cast = room([-50, 0, -50], [50, 40, 50])
    const eye: Vec3 = [8, 6, 8]
    expect(clearEye({ center: [0, 1, 0], points: points([0, 1, 0], 0.3), eye, fit: 12, minDist: 1.5, cast })).toBe(eye)
  })

  it('keeps under the roof limit for a side view', () => {
    const cast = room([-20, 0, -1], [20, 2, 1])
    const limit = (_d: Vec3, dist: number) => Math.min(dist, 3)
    const eye = clearEye({ center: [0, 1, 0], points: points([0, 1, 0], 0.2), eye: [0, 30, 0.5], fit: 6, minDist: 2, cast, limit })
    expect(Math.hypot(eye[0], eye[1] - 1, eye[2])).toBeLessThanOrEqual(3 + 1e-9)
  })

  it('never looks from under the floor at a part close to the ground', () => {
    // a deck 5 cm over a low box: every view from above meets it, and the floor is not something drawn
    const cast = room([-20, 0.35, -20], [20, 0.4, 20])
    const input = { center: [0, 0.15, 0] as Vec3, points: points([0, 0.15, 0], 0.12), eye: [3, 3, 3] as Vec3, fit: 1.5, minDist: 0.5, inside: 0.26, cast }
    expect(clearEye(input)[1]).toBeLessThan(0) // what the floor prevents
    const eye = clearEye({ ...input, floor: 0.1 })
    expect(eye[1]).toBeGreaterThanOrEqual(0.1 - 1e-9)
    expect(clearFrom(eye, [input.center], cast)).toBe(true)
  })

  it('looks from above again when the view from below it kept would stand under the floor', () => {
    const up: Vec3 = [0, -0.17, 0.985]
    expect(aboveFloor(up, [0, 2.6, 0], 6, 0.1)).toBe(up) // high enough to look up at
    const d = aboveFloor(up, [0, 0.5, 0], 6, 0.1)
    expect(d[1]).toBeGreaterThan(0)
    expect(d[2]).toBeGreaterThan(0) // the same side
    expect(Math.hypot(...d)).toBeCloseTo(1, 6)
  })
})
