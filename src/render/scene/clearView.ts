// Framing that does not end behind a wall. focusOn keeps the view direction and backs off until the parts fit, so a
// part under a mezzanine deck, framed from outside or from the floor above, was framed from above the deck: the
// person saw its outline on grey. After that framing, lines from points on the part to the camera say whether
// anything is in between. If so, other angles are tried at the same distance: lower on the same side, then the
// sides, then the opposite side. If none is clear, the camera comes closer along each of them until the line is
// clear. If no angle is free, it stands at the place beside the part that sees the most of it, never inside the
// part: the part is not an obstacle to its own sight, so from inside it every line looks clear.

import { minus, plus, times, unit } from '../../core/geometry/affine'
import type { Vec3 } from '../../core/rig/rigPose'

/** The distance from `origin` along the unit `direction` to the first thing drawn that is not being framed, within
 *  `max`, or null when the way is clear. */
export type ObstacleCast = (origin: Vec3, direction: Vec3, max: number) => number | null

export interface ClearViewInput {
  /** the framed parts' centre: the camera looks at it */
  center: Vec3
  /** where on the parts sight is tested: the centre first, then points toward the corners of their box */
  points: readonly Vec3[]
  /** where the usual framing put the camera */
  eye: Vec3
  /** the distance the usual framing stands at, for a direction tried instead */
  fit: number
  /** closer than this the parts do not fit the view */
  minDist: number
  /** the parts' own radius: closer than this the camera stands inside them */
  inside?: number
  cast: ObstacleCast
  /** how far the camera may stand along a direction (under a roof, focusOn's distanceUnderRoof) */
  limit?: (direction: Vec3, dist: number) => number
  /** the lowest height the camera may look up from, so a view from below stays over the floor */
  floor?: number
}

/** metres kept between the camera and the obstacle it is moved in front of */
export const CLEAR_MARGIN = 0.25
/** the heights above the horizon other angles are tried at, in degrees: lower than a usual framing, and once from
 *  below, for a part mounted under a deck (a drive under a belt), which every view from above meets the deck for */
export const TRY_ELEVATIONS = [25, 10, -10] as const
/** the turns tried around the part from the side the camera was on, in degrees; the world's axes are tried as well,
 *  since aisles in a building run along them */
const TURNS = [0, -45, 45, -90, 90, -135, 135, 180]

interface Tried {
  eye: Vec3
  seen: number
  dist: number
}

/** where the camera stands after the parts' sight is cleared: `eye` itself when the part is already seen */
export function clearEye(input: ClearViewInput): Vec3 {
  const { center, points, eye, cast } = input
  const away = minus(eye, center)
  const dist = Math.hypot(...away)
  if (dist < 1e-6 || visible(points, eye, cast)) return eye
  // the points a camera can see: not inside something else
  const open = input.inside ? points.filter((p) => !embedded(p, cast, input.inside!)) : points
  const targets = open.length > 0 ? open : points
  const all = targets.length
  const dir = times(away, 1 / dist)
  const dirs = directions(Math.atan2(dir[0], dir[2]))
  const farthest = (d: Vec3): number => {
    const far = input.limit ? input.limit(d, input.fit) : input.fit
    if (input.floor === undefined || d[1] >= 0) return far
    return Math.min(far, Math.max(0, (center[1] - input.floor) / -d[1]))
  }

  // another angle at the framing's own distance
  for (const d of dirs) {
    const far = farthest(d)
    if (far < input.minDist) continue
    const at = plus(center, times(d, far))
    if (seen(targets, at, cast) === all) return at
  }

  // closer along an angle, the first one included, until the line is clear; the farthest such view wins
  const outside = input.inside ?? 0
  let clear: Tried | null = null
  let best: Tried | null = null
  let roomiest: Tried | null = null
  for (const d of [dir, ...dirs]) {
    const far = d === dir ? dist : farthest(d)
    const hits = targets.map((p) => cast(p, d, far))
    // two stands along each angle: as far as the points still seen at the fitting distance allow, and as far as the
    // points not hidden right at the part allow (a drive under a belt: its top is never seen from below)
    for (const near of [input.minDist, outside]) {
      const reach = Math.max(Math.min(pulledIn(hits, far, near), far), 0.05)
      const at = plus(center, times(d, reach))
      const tried = { eye: at, seen: seen(targets, at, cast), dist: reach }
      if (tried.seen === all && reach >= input.minDist && (!clear || reach > clear.dist + 1e-6)) clear = tried
      // no angle free: the place outside the part that sees the most of it, then the farthest
      if (reach >= outside && (!best || tried.seen > best.seen || (tried.seen === best.seen && reach > best.dist + 1e-6))) best = tried
      // boxed in closer than its own size: as far from it as there is room
      if (!roomiest || reach > roomiest.dist + 1e-6) roomiest = tried
    }
  }
  return (clear ?? best ?? roomiest!).eye
}

/** `d`, or the same side from above when standing `dist` along `d` would put the camera under `floor`. A view from
 *  below leaves the camera looking up, and the next part framed would keep that direction. */
export function aboveFloor(d: Vec3, center: Vec3, dist: number, floor: number): Vec3 {
  if (d[1] >= 0 || center[1] + d[1] * dist >= floor) return d
  const azimuth = Math.atan2(d[0], d[2])
  const up = (TRY_ELEVATIONS[0] * Math.PI) / 180
  return [Math.sin(azimuth) * Math.cos(up), Math.sin(up), Math.cos(azimuth) * Math.cos(up)]
}

/** the directions tried, in order: lower on the camera's side, then turning round the part to the opposite side */
function directions(azimuth: number): Vec3[] {
  const turns = TURNS.map((t) => azimuth + (t * Math.PI) / 180)
  for (let k = 0; k < 4; k++) {
    const axis = (k * Math.PI) / 2
    if (turns.every((a) => Math.abs(Math.atan2(Math.sin(a - axis), Math.cos(a - axis))) > 0.05)) turns.push(axis)
  }
  // nearest the camera's side first
  const off = (a: number): number => Math.abs(Math.atan2(Math.sin(a - azimuth), Math.cos(a - azimuth)))
  turns.sort((a, b) => off(a) - off(b))
  const out: Vec3[] = []
  for (const a of turns)
    for (const elevation of TRY_ELEVATIONS) {
      const up = (elevation * Math.PI) / 180
      out.push(unit([Math.sin(a) * Math.cos(up), Math.sin(up), Math.cos(a) * Math.cos(up)]))
    }
  return out
}

/** is the part seen from `eye`: its centre and at least half of its points. A part a neighbour hides a corner of
 *  keeps its usual framing. */
function visible(points: readonly Vec3[], eye: Vec3, cast: ObstacleCast): boolean {
  if (!clearLine(points[0]!, eye, cast)) return false
  return seen(points, eye, cast) * 2 >= points.length
}

/** How far along an angle the camera may stand, from where each point's way out along it is blocked (`hits`, null
 *  when clear). A point blocked closer than `near` is hidden from this side whatever the distance, so it does not
 *  hold the camera in; it still counts as not seen. */
function pulledIn(hits: readonly (number | null)[], far: number, near: number): number {
  let at = far
  for (const hit of hits) if (hit !== null && hit >= near) at = Math.min(at, hit - CLEAR_MARGIN)
  return at
}

const AXES: readonly Vec3[] = [[1, 0, 0], [0, 1, 0], [0, 0, 1]]

/** Is `p` inside something else drawn (a beam a drive hangs from, running through the drive's box): along some axis
 *  there is a surface within `near` on both sides. No camera sees such a point, and counting it held the camera
 *  inside the part. */
function embedded(p: Vec3, cast: ObstacleCast, near: number): boolean {
  return AXES.some((a) => cast(p, a, near) !== null && cast(p, times(a, -1), near) !== null)
}

/** how many of the points have a clear line to `eye` */
function seen(points: readonly Vec3[], eye: Vec3, cast: ObstacleCast): number {
  let n = 0
  for (const p of points) if (clearLine(p, eye, cast)) n++
  return n
}

function clearLine(p: Vec3, eye: Vec3, cast: ObstacleCast): boolean {
  const v = minus(eye, p)
  const len = Math.hypot(...v)
  return len < 1e-6 || cast(p, times(v, 1 / len), len) === null
}
