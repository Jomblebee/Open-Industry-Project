import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { declareBuiltIns } from '../../../scripts/lib/builtIns.mjs'
import { loadProject } from '../../../scripts/lib/projectLibrary.mjs'
import { savedRuns } from '../../../scripts/lib/savedRuns.mjs'
import { runBoth } from '../../../scripts/lib/worldRun.mjs'
import { openWorker } from './worker-client.mjs'

const target = resolve(import.meta.dirname, '../target')
const exe = resolve(target, 'release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')

test('native conveyor placement and parameter edits agree in both builds', {
  timeout: 90000,
}, async () => {
  const { binding } = JSON.parse(readFileSync(resolve(target, 'palletizer.world.json')))
  const saved = savedRuns('guided')
  const vite = await createServer()
  const load = path => vite.ssrLoadModule('/' + path + '.ts')
  try {
    await lockDownForParts(vite)
    const { failures } = await declareBuiltIns(vite)
    assert.deepEqual(failures, [])
    const { project: jam, errors } = await loadProject(vite, resolve('examples/projects/jam-detect'))
    assert.ok(jam, errors?.join('\n'))
    const { getPackage } = await load('src/core/parts/partRegistry')
    const { definitionsUsedBy } = await load('src/core/parts/partPackage')
    const { nativeScene } = await load('src/sim/nativeScene')
    const { prepareScene } = await load('src/sim/projectRuntime')
    const { plcConfig } = await load('scripts/lib/nativeWorldPlc')

    function request(project) {
      const { scene, hz } = prepareScene(project)
      scene.packages = definitionsUsedBy(scene.parts, getPackage)
      const { ports, commands } = plcConfig(project)
      return { scene: nativeScene(scene), hz, commands, ports }
    }

    async function compare(name, project, transfer) {
      const start = request(project)
      for (const pkg of start.scene.packages) {
        const recipe = binding.catalog.contact.find(r => r.id === pkg.id)
        assert.equal(recipe?.signature, pkg.signature, pkg.id)
      }
      const run = await runBoth(vite, exe, start)
      try {
        assert.ok(run.ready.guided && run.ready.plc)
        for (let i = 0; i < 8; i++) {
          if (i === 1) run.send({ type: 'writePlcVars', values: { Start: true } })
          if (transfer === 'grab' && i === 3) run.send({ type: 'grabBody', bodyId: 1 })
          if (transfer === 'grab' && i === 4) run.send({ type: 'releaseBody', bodyId: 1 })
          const leaves = (transfer === 'grab' && i === 3) || (transfer === 'exit' && i === 5)
          await run.step(start.hz, ...(leaves ? ['worldCapabilities'] : []))
        }
        assert.ok(run.desktop.frame.stepStats.nativeSceneCompiled)
        saved.check(name, run.result)
        return run.log.checks
      } finally { run.close() }
    }

    const original = await compare('jam-detect', jam)
    const moved = structuredClone(jam)
    moved.scene.parts.find(p => p.id === 'eye').position[0] = 1.6
    assert.notDeepEqual(await compare('a moved sensor', moved), original)
    const slower = structuredClone(jam)
    slower.scene.parts.find(p => p.id === 'belt').params.speed = 0.65
    assert.notDeepEqual(await compare('a slower belt', slower), original)
    assert.notDeepEqual(await compare('a box taken off the line', jam, 'grab'), original)
    const edge = structuredClone(jam)
    for (const part of edge.scene.parts) part.position[0] += 25
    await compare('a box leaving the lane', edge, 'exit')

    // A live sensor edit on a running guided line goes on in contact physics.
    {
      const start = request(structuredClone(jam))
      const run = await runBoth(vite, exe, start)
      try {
        assert.ok(run.ready.guided && run.ready.editable && run.ready.plc)
        await run.step(start.hz * 2)
        run.send({ type: 'writePlcVars', values: { Start: true } })
        await run.step(start.hz * 2)
        assert.ok(run.frame.ids.length > 0, 'expected live moving boxes before edit')
        const edited = structuredClone(jam.scene)
        const eye = edited.parts.find(p => p.id === 'eye')
        eye.position = [eye.position[0] + 0.2, eye.position[1], eye.position[2]]
        run.send({ type: 'update', scene: edited, nativeSignatures: start.scene.packages })
        assert.equal((await run.expect('worldCapabilities')).guided, false)
        await run.step(start.hz)
        const eyeIndex = edited.parts.findIndex(p => p.id === 'eye')
        const shifted = { ...eye, position: [eye.position[0] + 0.15, eye.position[1], eye.position[2]] }
        run.send({ type: 'updatePatch', changes: [[eyeIndex, shifted]] })
        await run.step(start.hz * 2)
        saved.check('a sensor moved during the run', run.result)
        assert.ok(run.desktop.frame.stepStats.nativeWorld)
        assert.ok(run.desktop.frame.stepStats.nativeGuidedSteps > 0)
      } finally { run.close() }
    }

    // An unsupported edit leaves the guided state as it was and asks for the other host.
    {
      const start = request(structuredClone(jam))
      const run = await runBoth(vite, exe, start)
      try {
        assert.ok(run.ready.editable)
        run.send({ type: 'writePlcVars', values: { Start: true } })
        const { finalWorld, checks } = await run.step(start.hz * 2)
        // A definition that becomes JavaScript needs the other host.
        const pkg = { id: 'oip.diffuse-sensor', behavior: 'definePart({ step() {} })', geometry: { kind: 'rig', links: [], joints: [] } }
        run.send({ type: 'reloadPackage', pkg })
        await run.expect('requiresHost')
        run.send({ type: 'handoff', seq: 20 })
        const reply = await run.expect('runLog')
        assert.equal(reply.log.finalWorld, finalWorld)
        assert.equal(reply.finalPlc, checks.at(-1).plc)
      } finally { run.close() }
    }

    for (const edit of [
      scene => { scene.parts.find(p => p.id === 'belt').params.speed = 'fast' },
      scene => { scene.packages.find(p => p.id === 'oip.diffuse-sensor').signature += 'edited' },
    ]) {
      const msg = request(structuredClone(jam))
      edit(msg.scene)
      const worker = openWorker(exe)
      try {
        worker.send({ ...msg, type: 'compile' })
        assert.ok((await worker.receive('needsPlan')).reason)
      } finally { worker.close() }
    }
    saved.finish()
  } finally { await vite.close() }
})
