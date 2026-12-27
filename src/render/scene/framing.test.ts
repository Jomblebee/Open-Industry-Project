import { describe, expect, it } from 'vitest'
import { createPart, emptyScene } from '../../core/scene/scene'
import type { PartInstance } from '../../core/types'
import { testFactory } from './fixture'
import { frame } from './framing'
import { Projection, poseOf } from './projection'
import { Queries } from './queries'

describe('framing a part (framing.ts)', () => {
  const camera = new Projection(poseOf([0, 10, 10], [0, 0, 0]), 'perspective', { width: 100, height: 100, left: 0, top: 0 })

  const framed = (parts: PartInstance[]) => {
    const { factory, table, dispose } = testFactory()
    factory.sync({ ...emptyScene(), parts })
    const queries = new Queries(factory, table, () => camera, () => new Float32Array())
    const { pose } = frame(queries, parts, camera, ['far'])
    dispose()
    return pose
  }

  it('frames a hidden part at its footprint, not at the world origin', () => {
    const part = { ...createPart('group', 'far', [40, 0, -25]), visible: false } as PartInstance
    const pose = framed([part])
    expect(pose.tx).toBeCloseTo(40, 0)
    expect(pose.tz).toBeCloseTo(-25, 0)
  })
})
