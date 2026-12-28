// Live edits that rebuild a machine, through the desktop worker.
import { after, test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { declareBuiltIns } from '../../../scripts/lib/builtIns.mjs'
import { openWorker } from './worker-client.mjs'

const exe = resolve(import.meta.dirname, '../target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')
const part = (name, id, position, rotationY = 0, params = {}) =>
  ({ type: 'part', packageId: 'oip.' + name, id, position, rotationY, params })

const vite = await createServer()
after(() => vite.close())
const load = name => vite.ssrLoadModule('/src/' + name + '.ts')
await lockDownForParts(vite)
const { failures, packages } = await declareBuiltIns(vite)
assert.deepEqual(failures, [])
const { SCENE_VERSION } = await load('core/types/index')
const { nativeScene } = await load('sim/nativeScene')

test('machines are added, moved and deleted in a running world, and the recording replays the same', {
  timeout: 60000,
}, async () => {
  const belt = (id, z, y = .8) => part('belt-conveyor', id, [-2, y, z], 0, { speed: 1, fpmUnits: false })
  const crane = part('gantry', 'crane', [0, 0, 5], 0, { commandTag: 'Row', executeTag: 'Go', gripperTag: 'Vacuum' })
  const rows = [
    belt('still', 0), belt('moved', 3),
    part('box', 'a', [-1.5, 1.02, 0]), part('box', 'b', [-1.5, 1.02, 3]),
    part('polybag', 'bag', [0, .75, 5], 0, { length: .6, height: .02, width: .4, mass: 1 }), crane,
  ]
  const scene = { version: SCENE_VERSION, parts: rows, packages }
  const compile = { type: 'compile', scene: nativeScene(scene), hz: 60, recordInputs: true,
    commands: [{ type: 'setPaused', paused: true }, { type: 'setTags', tags: { Row: 1, Go: true, Vacuum: true } }] }
  const low = belt('moved', 3, .5)
  const added = belt('added', -3)
  const edits = {
    // A drag passes through here. The run must not stop to rebuild the belt.
    1: { type: 'updatePatch', changes: [[1, belt('moved', 3.4)]], preview: true },
    2: { type: 'updatePatch', changes: [[1, low]] },
    3: { type: 'update', scene: { ...scene, parts: [...rows.slice(0, 1), low, ...rows.slice(2, 5), added] } },
    5: { type: 'update', scene: { ...scene, parts: [rows[0], ...rows.slice(2, 5), added] } },
  }
  const w = openWorker(exe)
  const review = openWorker(exe)
  try {
    w.send(compile)
    assert.ok((await w.receive('ready')).editable)
    for (let i = 1; i <= 6; i++) {
      if (edits[i]) w.send(edits[i])
      w.send({ type: 'step', steps: 60, seq: i })
      assert.equal((await w.receive('stepped')).steps, 60)
    }
    w.send({ type: 'readRun', seq: 9 })
    const { log } = await w.receive('runLog')
    assert.deepEqual(log.inputs.map(r => r.input.type), ['setTags', 'updatePatch', 'update', 'update'])
    assert.equal(log.checks.length, 6)
    review.send({ ...compile, type: 'review', log: { ...log, physics: 'rust' }, step: 360 })
    const at = {}
    for (const step of [360, 120, 240, 180, 300]) {
      if (step < 360) review.send({ type: 'seek', step })
      const frame = await review.receive('frame')
      assert.equal(frame.checkpoint.world, log.checks.find(c => c.step === step).world, 'step ' + step)
      at[step] = frame
    }
    assert.ok(at[360])
  } finally { w.close(); review.close() }
})

test('a saved definition and a stacked load join a running world, and a rewind keeps them', { timeout: 60000 }, async () => {
  const eye = part('diffuse-sensor', 'eye', [0, 1, 4], 0, { tag: 'Eye' })
  const rows = [part('belt-conveyor', 'line', [-2, .8, 0], 0, { speed: .5, fpmUnits: false }), eye, part('box', 'a', [-1.5, 1.02, 0])]
  const scene = { version: SCENE_VERSION, parts: rows, packages }
  const stock = packages.find(p => p.id === 'oip.diffuse-sensor')
  const behavior = stock.behavior.replace(/(oip \w+ \{)/, '$1\n  param spare: number = 1;')
  assert.notEqual(behavior, stock.behavior)
  const pallet = part('unit-load', 'load', [0, 0, 8], 0, { courses: 2 })
  const edits = {
    2: { type: 'reloadPackage', pkg: { id: stock.id, behavior } },
    3: { type: 'update', scene: { ...scene, parts: [...rows, pallet] } },
    5: { type: 'updatePatch', changes: [[3, { ...pallet, params: { courses: 1 } }]] },
  }
  const w = openWorker(exe)
  try {
    w.send({ type: 'compile', scene: nativeScene(scene, true), hz: 60, recordInputs: true, commands: [{ type: 'setPaused', paused: true }] })
    assert.ok((await w.receive('ready')).editable)
    const step = async (steps, seq) => {
      w.send({ type: 'step', steps, seq })
      assert.equal((await w.receive('stepped')).steps, steps)
    }
    const read = async seq => {
      w.send({ type: 'readRun', seq })
      return (await w.receive('runLog')).log
    }
    for (let i = 1; i <= 6; i++) {
      if (edits[i]) w.send(edits[i])
      // The simple lane solver hands the line to the general one, in the same world.
      if (i === 2) assert.equal((await w.receive('worldCapabilities')).editable, true)
      await step(60, i)
    }
    const log = await read(10)
    assert.deepEqual(log.inputs.map(r => r.input.type), ['reloadPackage', 'update', 'updatePatch'])
    // Back before the restack, and forward through the same steps.
    w.send({ type: 'rewind', step: 200, seq: 11 })
    const back = await w.receive('rewound')
    assert.equal(back.accepted, true)
    assert.equal(back.step, 200)
    await step(40, 12)
    w.send(edits[5])
    await step(120, 13)
    const again = await read(14)
    assert.deepEqual(again.checks, log.checks)
    assert.equal(again.finalWorld, log.finalWorld)
  } finally { w.close() }
})
