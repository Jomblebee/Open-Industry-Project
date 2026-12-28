import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { declareBuiltIns } from '../../../scripts/lib/builtIns.mjs'
import { savedRuns } from '../../../scripts/lib/savedRuns.mjs'
import { runBoth } from '../../../scripts/lib/worldRun.mjs'
import { openWorker } from './worker-client.mjs'

const exe = resolve(import.meta.dirname, '../target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')
const part = (name, id, position, rotationY = 0, params = {}) =>
  ({ type: 'part', packageId: 'oip.' + name, id, position, rotationY, params })
const mixed = [
  part('belt-conveyor', 'belt', [-2, .8, 0], 0, { runTag: 'Drive', speed: 1 }),
  part('box', 'stock', [0, 1.02, 0]),
  part('diffuse-sensor', 'sensor', [.4, .8, -.9], 0, { tag: 'Seen' }),
  part('push-button', 'start', [3, 1, -3], 0, { tag: 'Start' }),
  part('stack-light', 'beacon', [4, 1, -3], 0, { tag: 'Beacon' }),
  part('six-axis-robot', 'robot', [3, 0, 3]),
  part('pallet', 'skid', [4, .15, 4]),
]
test('native contact compiler assembles rotated stock parts, the same in both builds', {
  timeout: 120000,
}, async () => {
  const saved = savedRuns('contact-scene')
  const vite = await createServer()
  const load = name => vite.ssrLoadModule('/src/' + name + '.ts')
  try {
    await lockDownForParts(vite)
    const { failures, packages } = await declareBuiltIns(vite)
    assert.deepEqual(failures, [])
    const { SCENE_VERSION } = await load('core/types/index')
    const { nativeScene } = await load('sim/nativeScene')
    async function compare(name, parts, { edit = false, tags, check } = {}) {
      const scene = { version: SCENE_VERSION, parts, packages }
      const start = { scene: nativeScene(scene), hz: 60, commands: tags ? [{ type: 'setTags', tags }] : [] }
      const run = await runBoth(vite, exe, start)
      try {
        assert.ok(!run.ready.guided)
        const gate = part('fence', 'gate', [3, 0, 0], Math.PI / 2)
        for (let i = 1; i <= (edit ? 4 : 3); i++) {
          if (edit && i > 1) {
            assert.ok(run.ready.editable)
            const row = i === 3 ? { ...gate, position: [6, 0, 0] } : gate
            const next = { ...scene, parts: i === 4 ? parts : [...parts, row] }
            run.send(i === 3 ? { type: 'updatePatch', changes: [[parts.length, row]] } : { type: 'update', scene: next })
          }
          await run.step(60)
        }
        check?.(run.frame)
        saved.check(name, run.result)
        const { log } = run
        if (edit) {
          assert.deepEqual(log.inputs.map(r => r.input.type), ['update', 'updatePatch', 'update'])
          const command = { ...start, type: 'review' }
          const review = openWorker(exe)
          try {
            for (const i of [0, 2, 3, 1]) {
              review.send(i === 0 ? { ...command, log: { ...log, physics: 'rust' }, step: 60 }
                : { type: 'seek', step: log.checks[i].step })
              const frame = await review.receive('frame')
              assert.equal(frame.checkpoint.world, log.checks[i].world)
            }
          } finally { review.close() }
          const invalid = openWorker(exe)
          try {
            invalid.send({ ...command, log: { ...log, physics: 'rust', finalWorld: -999 }, step: log.end })
            await invalid.receive('unsupported')
          } finally { invalid.close() }
        }
      } finally { run.close() }
    }
    for (const [kind, params] of [['box', { cargoModel: 'softParcel' }], ['polybag', { height: .1, fill: .4 }]]) {
      await compare('soft ' + kind, [
        part(kind, 'bag', [0, 1.3, 0], 0, params),
        part('belt-conveyor', 'feed', [-2, .8, 0]),
        part('diffuse-sensor', 'eye', [0, .9, -.5], Math.PI * 1.5, { tag: 'Beam' }),
      ], { check: frame => assert.equal(frame.deformations?.length, 1, 'the product is soft') })
    }
    await compare('a mixed cell', mixed, { edit: true })
    // A gantry catches a bag that is falling past its tool, carries it aside and keeps hold of it.
    await compare('a gantry and a bag', [
      part('polybag', 'bag', [0, .75, 0], 0, { length: .6, height: .02, width: .4, mass: 1 }),
      part('gantry', 'crane', [0, 0, 0], 0, { commandTag: 'Row', executeTag: 'Go', gripperTag: 'Vacuum' }),
    ], { tags: { Row: 1, Go: true, Vacuum: true }, check({ positions, deformations }) {
      assert.ok(Math.abs(positions[0] + 1.4) < .05 && Math.abs(positions[2] - .6) < .05, 'The gantry carries the bag')
      assert.equal(deformations?.length, 1, 'A gripped bag stays soft')
    } })
    await compare('belts beside a turntable', [
      part('belt-conveyor', 'in', [0, .8, 3], Math.PI / 2),
      part('belt-conveyor', 'out', [0, .8, -1.17], Math.PI / 2),
      part('box', 'parcel', [0, 1.04, 1.7], Math.PI / 2),
      part('turntable-conveyor', 'turn', [0, .8, -7], Math.PI / 2),
      part('despawner', 'exit', [0, .8, -5], Math.PI / 2),
    ])
    // A pitched or rolled conveyor. A drawn bed uses the heading alone, and a roller bed tilts its deck.
    const tilted = (...args) => ({ ...part(...args), rotationX: -.07, rotationZ: .15 })
    const conveyors = packages.filter(pkg => pkg.conveyor).map(pkg => pkg.id.slice(4))
    assert.ok(conveyors.length >= 6)
    await compare('tilted conveyors', conveyors.flatMap((name, i) => [
      tilted(name, 'bed' + i, [8 * i - 24, .8, 0], .7),
      part('box', 'load' + i, [8 * i - 24, 1.35, 0]),
    ]))
    await compare('a tilted merge', [
      { ...part('roller-conveyor', 'main', [0, .8, 0]), rotationX: .05 },
      { ...part('spur-conveyor', 'arm', [0, .8, 1.6], Math.PI / 2), rotationZ: .05 },
      part('box', 'load', [-1, 1.35, 0]),
    ], { edit: true })
    const ride = (name, rotationZ, params, check) => compare('a ride on a tilted ' + name, [
      { ...part(name, 'bed', [0, .8, 0], 0, { speed: .5, ...params }), rotationZ },
      part('box', 'load', [0, 1.1, 0]),
    ], { check: frame => check(Array.from(frame.positions)) })
    // Three seconds at 0.5 m/s, less the short drop onto the bed.
    await ride('belt-conveyor', .1, { segments: [[6, 0]] }, ([x, y]) => {
      assert.ok(x > 1.2 && x < 1.55, 'The belt carries the box at its speed: ' + x)
      assert.ok(Math.abs(y - 1) < .01, 'The belt runs level: ' + y)
    })
    await ride('roller-conveyor', .1, { length: 6 }, ([x, y]) => {
      assert.ok(x > 1.1 && x < 1.55, 'The rollers carry the box up the slope: ' + x)
      // The box center is half its 0.4 m height above the deck, square to it.
      assert.ok(Math.abs(y - (.8 + x * Math.tan(.1) + .2 / Math.cos(.1))) < .015, 'The box climbs at the angle of the deck: ' + y)
    })
    // A box on a 1 m block rolled 0.12 rad lies flat on the slope, 1.2 m from the block's base along its own up axis.
    await compare('a box on a rolled block', [
      { ...part('shape', 'block', [0, .8, 0]), rotationZ: .12 },
      part('box', 'load', [0, 2.3, 0]),
    ], { check({ positions: [x, y], quats: [, , qz] }) {
      const along = (x + 1.2 * Math.sin(.12)) / Math.cos(.12)
      assert.ok(Math.abs(y - (.8 + 1.2 * Math.cos(.12) + along * Math.sin(.12))) < .002, 'The box rests on the slope: ' + y)
      assert.ok(Math.abs(2 * Math.asin(qz) - .12) < .002, 'The box lies at the angle of the slope: ' + qz)
    } })
    await compare('boxes on tilted shapes', ['cylinder', 'cone', 'ramp'].flatMap((shape, i) => [
      { ...part('shape', shape, [3 * i, .8, 0], .4, { shape }), rotationX: .1, rotationZ: -.08 },
      part('box', 'load' + i, [3 * i, 2.3, 0]),
    ]))
    await compare('every catalog part', packages.map((pkg, i) => part(pkg.id.slice(4), 'station' + i,
      [8 * (i % 6) - 20, .8, 8 * Math.floor(i / 6) - 20])))
    saved.finish()
  } finally { await vite.close() }
})
