import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { declareBuiltIns } from '../../../scripts/lib/builtIns.mjs'
import { openWorker } from './worker-client.mjs'

const exe = resolve(import.meta.dirname, '../target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')
const HZ = 60
const box = (name, size, extra = {}) => ({ name, shape: { kind: 'box', size }, offset: [0, .2, 0], ...extra })
const link = box('b', [2, .05, .6], { conveys: true })
const drive = 'component surfaceDrive { speedParam: "speed" };'
const plain = 'oip P { param length: number = 1.2; param tilt: number = 10; param scale: number = 1.5; output on: bool = "On"; write on = true; }'
const spur = `oip P {
  param speed: number = 0.5; param a: number = 30; param b: number = -10;
  param width: number = 0.6 { handle: { kind: "face", axis: "z" } };
  param length: number = 2 { handle: { kind: "face", axis: "x", angleFrontParam: "a", angleBackParam: "b" } };
  ${drive}
}`
const swept = `oip P {
  param speed: number = 0.5; param width: number = 0.8; param left: bool = true; param right: bool = false;
  param rows: numberList = [[3, 0, 0, 0], [90, 1.2, 0.2, 0]] { arity: 4, handle: { kind: "sweep", widthParam: "width", leftGuardParam: "left", rightGuardParam: "right" } };
  draw { mesh foot { collision: "box" }; box foot(vec3(0.1, 0.1, 0.1), vec3(0, -0.4, 0)); }
  component surfaceDrive { surface: "linear", speedParam: "speed" };
}`
const rig = (links, extra) => ({ kind: 'rig', bounds: { length: 2, width: 1, top: .5, bottom: 0 }, joints: [], links, ...extra })
const bed = kind => ({ bed: kind, surface: 'belt', speedParam: 'speed' })
const made = {
  swept: [{ kind: 'drawn', conveys: true, bounds: { length: 2, width: .8, top: .2 } }, swept, bed('sweep')],
  spur: [rig([link, box('g', [1.6, .2, .03], { sideGuard: 'left', offset: [0, .3, -.33] })]), spur, bed('spur')],
  rollers: [rig([{ name: 'r', shape: { kind: 'cylinder', radius: .05, height: .6 }, offset: [0, .2, 0], rotation: [Math.PI / 2, 0, 0], array: { copies: 5, step: [.12, 0, 0], centered: true } }]), plain],
  grid: [rig([box('a', [.1, .1, .1], { array: { grid: { x: { sizeParam: 'length', maxSpacing: .3 }, z: { sizeParam: 'length', maxSpacing: .3 } } } })]), plain],
  world: [rig([box('a', [.1, .4, .1], { array: { distribute: { axis: 0, spanParam: 'length', maxSpacing: .5, worldPhase: true } } })]), plain],
  slope: [rig([box('a', [1, .1, 1])], { inclineParam: 'tilt' }), plain],
}
const copied = ['belt-conveyor', 'curved-conveyor', 'curved-roller-conveyor', 'spur-conveyor', 'spur-roller-conveyor', 'chain-transfer', 'diverter', 'light-curtain']

test('project parts and copies of catalog parts start without a scene worker', { timeout: 180000 }, async t => {
  const vite = await createServer()
  const load = name => vite.ssrLoadModule('/src/' + name + '.ts')
  try {
    await lockDownForParts(vite)
    const { packages } = await declareBuiltIns(vite)
    const { SCENE_VERSION } = await load('core/types/index')
    const { SimWorld } = await load('sim/world')
    const { nativeScene } = await load('sim/nativeScene')
    const { buildPackage } = await load('sim/buildPackage')
    const { registerPackage } = await load('core/parts/partRegistry')
    const contacts = await (await load('sim/contactModule')).default()
    const stock = id => packages.find(pkg => pkg.id === 'oip.' + id)
    const near = ['box', 'belt-conveyor', 'roller-conveyor'].map(stock)

    async function run(pkg, parts, steps = 2 * HZ) {
      const used = [pkg, ...near]
      registerPackage(pkg, true)
      for (const p of near) registerPackage(p, true)
      const scene = { version: SCENE_VERSION, parts: parts.map(([id, packageId, position, rotationY = 0, params = {}]) =>
        ({ type: 'part', id, packageId, position, rotationY, params })), packages: used }
      const world = new SimWorld(contacts, scene, { hz: HZ })
      const w = openWorker(exe)
      try {
        for (let i = 0; i < steps; i++) world.step()
        w.send({ type: 'compile', scene: nativeScene(scene, true), hz: HZ, commands: [{ type: 'setPaused', paused: true }], recordInputs: true })
        const ready = await w.receive('ready')
        assert.ok(ready.compiled)
        w.send({ type: 'step', steps, seq: 1 })
        await w.receive('stepped')
        w.send({ type: 'readRun', seq: 2 })
        const { log } = await w.receive('runLog')
        assert.equal(log.checks.at(-1).world, world.stateHash())
        return Array.from(world.frame().positions)
      } finally { w.close(); world.dispose() }
    }
    const beside = id => [
      ['unit', id, [0, 1, 0]],
      ['in', 'oip.belt-conveyor', [-5, 1, 0]],
      ['side', 'oip.roller-conveyor', [.2, 1, 1.5], Math.PI / 2],
      ['case', 'oip.box', [.05, 1.9, .03], .1],
    ]
    const parts = Object.fromEntries(Object.entries(made).map(([name, [geometry, script, conveyor]]) =>
      [name, buildPackage({ id: 'test.' + name, name, category: 'Equipment', geometry, ...conveyor && { conveyor } }, script)]))
    for (const [name, pkg] of Object.entries(parts)) {
      await t.test(name, async () => {
        await run(pkg, [['unit', pkg.id, [0, 1, 0], .3], ['case', 'oip.box', [.05, 1.9, .03], .1]])
        if (pkg.conveyor) await run(pkg, beside(pkg.id))
      })
    }
    for (const name of copied) {
      await t.test('copy of ' + name, async () => {
        const pkg = { ...structuredClone(stock(name) ?? packages.find(p => p.id.endsWith(name))), id: 'test.copy' }
        delete pkg.origin
        await run(pkg, beside(pkg.id))
      })
    }
    await t.test('a turned deck carries along its own heading at its set speed', async () => {
      const yaw = .5
      const at = async seconds => run(parts.swept, [['unit', 'test.swept', [0, 1, 0], yaw],
        ['case', 'oip.box', [.5 * Math.cos(yaw), 1.21, -.5 * Math.sin(yaw)], yaw]], seconds * HZ)
      const [from, to] = [await at(1), await at(3)]
      assert.ok(Math.abs(to[0] - from[0] - Math.cos(yaw)) < .01, `moved ${to[0] - from[0]} m in X`)
      assert.ok(Math.abs(to[2] - from[2] + Math.sin(yaw)) < .01, `moved ${to[2] - from[2]} m in Z`)
    })
  } finally { await vite.close() }
})
