// Operate a running world the way the editor does: hold, move and freeze products, use controls and write tags. The
// desktop and browser builds have to agree at each checkpoint and with the saved run (lib/savedRuns.mjs).
import assert from 'node:assert/strict'
import console from 'node:console'
import { resolve } from 'node:path'
import { createServer } from './lib/cliVite.mjs'
import { lockDownForParts } from './lib/cliLockdown.mjs'
import { declareBuiltIns } from './lib/builtIns.mjs'
import { loadProject } from './lib/projectLibrary.mjs'
import { openWorker } from '../apps/native/headless/worker-client.mjs'
import { savedRuns } from './lib/savedRuns.mjs'
import { compiledPlan, runBoth } from './lib/worldRun.mjs'

const exe = resolve(import.meta.dirname, '../apps/native/target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')

async function palletizer({ run, world, scene }) {
  await run()
  const bodyId = world.frame.ids[0]
  const partId = world.frame.partIds[0]
  assert.ok(partId, 'the demo starts with a product')
  const toggle = { type: 'usePart', partId: scene.parts.find(p => p.packageId === 'oip.box-spawner').id }
  const pose = { type: 'setGrabbedPose', bodyId, position: [16, 1, 8], quat: [0, 1, 0, 0] }
  await run()
  await run({ type: 'freezeBody', partId, frozen: true },
    { type: 'moveBody', partId, position: [15, 2, 10], rotation: [0, 1, 0, 0] })
  await run({ type: 'moveBody', partId, position: [15, 1, 10] })
  await run({ type: 'holdBody', partId, held: true },
    { type: 'setHoldTarget', partId, position: [12, 1, 8], rotationY: 0.3 })
  await run({ type: 'setHoldTarget', partId, position: [12, 2, 9], rotationY: 0.8 },
    { type: 'setPilotBody', position: [16, 0, 8] })
  await run({ type: 'holdBody', partId, held: false }, { type: 'setPilotBody', position: [12, 0, 9] })
  await run({ type: 'setPilotBody', position: null }, { type: 'grabBody', bodyId }, pose)
  await run({ ...pose, position: [14, 2, 9] })
  await run({ type: 'releaseBody', bodyId })
  await run(toggle)
  await run(toggle)
}

async function sortStation({ run }) {
  const freeze = frozen => ({ type: 'freezeBody', partId: 'box', frozen })
  const blocked = await run(freeze(true), { type: 'setTags', tags: { Hold: true } })
  assert.equal(blocked.Seen, 2)
  assert.equal(blocked.Done, 0)
  const clear = await run(freeze(false), { type: 'setTags', tags: {} })
  assert.equal(clear.Seen, 0)
  assert.equal(clear.Done, 1)
  assert.ok(clear.Cycle > 0)
}

async function feedInterlock({ run, world, scene }) {
  const stopped = await run({ type: 'setDrivenTags', tags: ['Motor'] },
    { type: 'setTags', tags: { Motor: false } })
  assert.equal(stopped.Made, 0)
  const moving = await run({ type: 'setTags', tags: { Motor: true } })
  assert.equal(moving.Made, 1)
  const { frame } = world
  const bodyId = frame.ids[0]
  assert.ok(bodyId)
  const partId = 'promoted'
  const product = {
    id: partId, type: 'part', packageId: 'oip.box', params: {},
    position: Array.from(frame.positions.slice(0, 3)), rotationY: 0,
  }
  await run({ type: 'adopt', bodyId, partId },
    { type: 'update', scene: { ...scene, parts: [...scene.parts, product] } },
    { type: 'freezeBody', partId, frozen: true })
  assert.equal(world.desktop.frame.sceneRevision, 1)
  const moved = { ...product, position: [3, 2, 1] }
  await run({ type: 'moveBody', partId, position: moved.position, rotation: null },
    { type: 'updatePatch', changes: [[scene.parts.length, moved]] })
  assert.equal(world.desktop.frame.sceneRevision, 2)
  assert.equal(world.frame.partIds[0], partId)
  assert.deepEqual(Array.from(world.frame.positions.slice(0, 3)), moved.position)
}

const saved = savedRuns('controls')
const vite = await createServer()
const load = src => vite.ssrLoadModule('/' + src + '.ts')
try {
  await lockDownForParts(vite)
  const { failures, packages } = await declareBuiltIns(vite)
  assert.deepEqual(failures, [])
  const { createPlcDemoScene } = await load('src/editor/demo/demoScenes')
  const { demoProject } = await load('src/editor/demo/demoAcceptance')
  const { createSdkPart } = await load('src/core/scene/scene')
  const { definitionsUsedBy } = await load('src/core/parts/partPackage')
  const { getPackage } = await load('src/core/parts/partRegistry')
  const { nativeScene } = await load('src/sim/nativeScene')
  const { prepareScene } = await load('src/sim/projectRuntime')
  const { plcConfig } = await load('scripts/lib/nativeWorldPlc')

  function startOf(project) {
    const { scene, hz } = prepareScene(project)
    scene.packages = definitionsUsedBy(scene.parts, getPackage)
    const plc = plcConfig(project)
    return { scene: nativeScene(scene, true), hz, commands: plc?.commands ?? [], ...(plc && { ports: plc.ports }) }
  }

  async function verify(project, exercise) {
    const start = startOf(project)
    const world = await runBoth(vite, exe, start)
    try {
      assert.equal(world.ready.plc, start.commands.length > 0)
      const inputs = start.commands.map(input => ({ step: 0, input }))
      async function run(...actions) {
        for (const input of actions) {
          world.send(input)
          inputs.push({ step: world.stepCount, input })
        }
        await world.step(start.hz)
        assert.deepEqual(world.log.inputs, inputs)
        return { ...world.tags }
      }
      await exercise({ run, world, scene: project.scene })
      saved.check(exercise.name, world.result)
      console.log('PASS', exercise.name, world.log.checks.length, 'desktop and browser checkpoints,', inputs.length, 'recorded commands')
    } finally { world.close() }
  }

  const demo = demoProject(createPlcDemoScene())
  await verify(demo, palletizer)
  function part(name, id, position, params) {
    const pkg = packages.find(p => p.id === 'oip.' + name)
    const result = createSdkPart(pkg, id, position, 0)
    Object.assign(result.params, params)
    return result
  }
  const station = parts => ({ version: demo.version, simHz: demo.simHz, scene: { version: demo.scene.version, parts } })
  await verify(station([
    part('box', 'box', [0, 0.3, 1], { color: '#17aa88' }),
    part('color-sensor', 'lens', [0, 0.2, 0], {
      colors: '#9c3300,#17aa88', tolerance: 2, maxRange: 1.5, colorTag: 'Seen',
    }),
    part('despawner', 'sink', [0, 0, 1], {
      length: 2, width: 2, height: 2, blockTag: 'Hold', countTag: 'Done', cycleTag: 'Cycle', rateTag: 'Rate',
    }),
  ]), sortStation)
  await verify(station([
    part('belt-conveyor', 'belt', [0, 0, 0], { speed: 0.8, fpmUnits: false, runTag: 'Motor' }),
    part('box-spawner', 'feed', [7, 3, 0], { boxesPerMinute: 6, conveyorId: 'belt', countTag: 'Made' }),
  ]), feedInterlock)

  // A pattern step can ask for the destination and a straight path in one scan.
  const { ROBOT_OP, ROBOT_MOVE } = await load('src/core/robot/robotController')
  const taught = [0, -5, 55, 0, 80, 0]
  await verify(station([
    part('six-axis-robot', 'robot', [0, 0, 0], {
      commandTag: 'Cmd', indexTag: 'Slot', executeTag: 'Exec',
      doneTag: 'Done', busyTag: 'Busy', faultTag: 'Fault',
      pose: [taught], waypoints: [taught, taught], lineSpeed: 50,
      pattern: [[1, 1, 2, 0, 0, 100, 0]],
      jobs: [[1, ROBOT_OP.movePattern, 1, ROBOT_MOVE.line, 100]],
    }),
  ]), async function robotPath({ run }) {
    const tags = (Exec, Slot) => ({ type: 'setTags', tags: { Exec, Cmd: 1, Slot } })
    await run({ type: 'setDrivenTags', tags: ['Exec', 'Cmd', 'Slot'] }, tags(false, 1))
    assert.equal((await run(tags(true, 1))).Busy, true)
    await run()
    assert.equal((await run()).Done, true)
    await run(tags(false, 2))
    assert.equal((await run(tags(true, 2))).Fault, true)
  })

  // The line sleeps until the program starts it.
  const { project: jam } = await loadProject(vite, resolve('examples/projects/jam-detect'))
  const start = startOf(jam)
  const guided = await runBoth(vite, exe, start)
  try {
    assert.equal(guided.ready.guided, true)
    for (let i = 0; i < 4; i++) {
      if (i === 2) guided.send({ type: 'writePlcVars', values: { Start: true } })
      await guided.step(60)
      if (i === 1) assert.equal(guided.tags.BeltRun, false)
    }
    assert.equal(guided.tags.BeltRun, true)
    saved.check('guided line', guided.result)
    console.log('PASS guided line wake after a PLC write, 4 checkpoints')
    const eye = jam.scene.parts.find(p => p.packageId === 'oip.diffuse-sensor')
    const { tags: outputs } = start.commands.find(c => c.type === 'setDrivenTags')
    // The lane solver writes every sensor's tag, so a tag taken over sends the run to contact physics.
    guided.send({ type: 'setDrivenTags', tags: [...outputs, eye.params.tag] })
    assert.equal((await guided.expect('worldCapabilities')).guided, false)
    for (const value of [true, false]) {
      guided.send({ type: 'setTags', tags: { [eye.params.tag]: value } })
      await guided.step(30)
      assert.equal(guided.tags[eye.params.tag], value, 'the sensor leaves a tag it does not own alone')
    }
    saved.check('a sensor tag taken over', guided.result)
    console.log('PASS a sensor tag taken over during a guided run')
  } finally { guided.close() }

  const line = station([
    part('roller-conveyor', 'lane', [0, 0.75, 0], { length: 6, width: 0.6, speed: 1,
      fpmUnits: false, leftGuard: false, rightGuard: false }),
    ...[-1, 0].map((x, i) => part('box', 'box' + i, [x, 0.85, 0], { length: 0.2, width: 0.2, height: 0.2 })),
  ])
  const plan = await compiledPlan(vite, startOf(line))
  assert.ok(plan.guided)
  const drag = openWorker(exe)
  try {
    drag.send({ type: 'init', plan, commands: [{ type: 'setPaused', paused: true }], recordInputs: true })
    assert.equal((await drag.receive('ready')).guided, true)
    const grab = { type: 'freezeBody', partId: 'box0', frozen: true }
    const move = { type: 'moveBody', partId: 'box0', position: [0, 2, 1], rotation: null }
    drag.send(grab)
    drag.send(move)
    await drag.receive('requiresHost')
    drag.send({ type: 'handoff', seq: 30 })
    const { log, pending } = await drag.receive('runLog')
    assert.deepEqual(log.inputs, [])
    assert.deepEqual(pending, [grab, move])
    console.log('PASS guided drag transfers both commands before freezing')
  } finally { drag.close() }
  // Shorten the interval the lane solver covers, so one paused request crosses its end. The next host must finish only
  // the steps that are left.
  const lane = new Uint32Array(plan.guided.layout.initial)
  new Float64Array(lane.buffer)[20] = 1.3
  plan.guided.layout.initial = Array.from(lane)
  const worker = openWorker(exe)
  try {
    worker.send({ type: 'init', plan, commands: [{ type: 'setPaused', paused: true }], recordInputs: true })
    assert.equal((await worker.receive('ready')).guided, true)
    worker.send({ type: 'step', steps: 120, seq: 31 })
    await worker.receive('requiresHost')
    worker.send({ type: 'handoff', seq: 32 })
    const { log, pending, paused } = await worker.receive('runLog')
    assert.ok(log.end > 0 && log.end < 120)
    assert.ok(paused)
    assert.deepEqual(pending, [{ type: 'step', steps: 120 - log.end, done: log.end, seq: 31 }])
    console.log('PASS guided transfer at step', log.end, 'with', pending[0].steps, 'steps left')
  } finally { worker.close() }
  saved.finish()
} finally {
  await vite.close()
}
