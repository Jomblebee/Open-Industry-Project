// Edit a running program online and warm, and branch a replay, in the desktop and browser builds. The program adds a
// fixed amount at every scan, so each expected value follows from the number of scans.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { openBrowserWorld, runBoth } from '../../../scripts/lib/worldRun.mjs'
import { openWorker } from './worker-client.mjs'

const exe = resolve(import.meta.dirname, '../target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')

const initialSource = `PROGRAM Main
VAR
  Count : DINT := 0;
  Step : DINT := 1;
  Label : STRING := 'init';
END_VAR
VAR RETAIN
  Saved : DINT := 0;
END_VAR
Count := Count + Step;
Saved := Saved + 1;
END_PROGRAM`

test('a program edited during a run and in a replay branch keeps and resets the right variables', {
  timeout: 60000,
}, async () => {
  const vite = await createServer()
  const load = path => vite.ssrLoadModule('/' + path + '.ts')
  try {
    await lockDownForParts(vite)
    const { SCENE_VERSION } = await load('src/core/types/index')
    const { nativeScene } = await load('src/sim/nativeScene')
    const { sceneToProject } = await load('src/core/project/project')
    const { plcConfig } = await load('scripts/lib/nativeWorldPlc')
    const project = sceneToProject({ version: SCENE_VERSION, parts: [] }, initialSource, 'Main', 10, undefined, undefined, 60)
    const { commands, ports } = plcConfig(project)
    const start = { scene: nativeScene(project.scene, true), hz: 60, commands, ports }

    const baseSource = commands.find(m => m.type === 'runProgram').runs[0].source
    const online = baseSource.replace('Count := Count + Step;', 'Count := Count + 10;').replace('Saved := Saved + 1;', 'Saved := Saved + 2;')
    const incompatible = baseSource.replace('Step : DINT := 1;', 'Step : DINT := 1;\n  Added : DINT := 0;')
    const warm = online.replace('+ 10;', '+ 100;').replace('+ 2;', '+ 5;')

    const run = await runBoth(vite, exe, start)
    let log
    let atThirty
    try {
      assert.ok(run.ready.plc)
      let seq = 1000
      const values = () => ({ count: run.plc.watch['Main.Count'], saved: run.plc.watch['Main.Saved'],
        scans: run.desktop.frame.stepStats.nativePlcScans })
      const apply = async (source, isWarm) => {
        run.send({ type: 'applyProgram', source, warm: isWarm, seq: ++seq })
        return (await run.expect('programApplied')).accepted
      }

      await run.step(30)
      atThirty = values()
      // One scan each 10 ms. The first follows the first step, so 29 steps of 1/60 s hold 48.
      assert.ok(Math.abs(atThirty.scans - 48) <= 1, atThirty.scans + ' scans')
      assert.deepEqual([atThirty.count, atThirty.saved], [atThirty.scans, atThirty.scans])

      // An edit takes effect after the scans of the step under way.
      assert.equal(await apply(online, false), true)
      await run.step(1)
      const edited = values()
      assert.equal(edited.count, edited.scans)
      await run.step(29)
      const atSixty = values()
      let scans = atSixty.scans - edited.scans
      assert.deepEqual([atSixty.count, atSixty.saved], [edited.count + 10 * scans, edited.saved + 2 * scans])

      // A changed layout is refused either way.
      assert.equal(await apply(incompatible, false), false)
      assert.equal(await apply(incompatible, true), false)
      // A warm edit keeps the RETAIN variable and starts the other again.
      assert.equal(await apply(warm, true), true)
      await run.step(1)
      const warmed = values()
      assert.equal(warmed.count, 0)
      assert.ok([2, 4].includes(warmed.saved - atSixty.saved), 'one or two scans of the old program come first')
      await run.step(59)
      const later = values()
      scans = later.scans - warmed.scans
      assert.ok(Math.abs(scans - 98) <= 1, scans + ' scans')
      assert.deepEqual([later.count, later.saved], [100 * scans, warmed.saved + 5 * scans])

      run.send({ type: 'writePlcVars', values: { 'Main.Label': 'batch-42' } })
      await run.step(10)
      assert.equal(run.plc.watch['Main.Label'], 'batch-42')

      run.send({ type: 'stopProgram' })
      assert.equal((await run.expect('plcCapabilities')).plc, false)
      await run.step(10)
      run.send({ type: 'runProgram', runs: [{ controller: null, source: baseSource, periodSec: 0.01 }] })
      assert.equal((await run.expect('plcCapabilities')).plc, true)
      // A scene with no products to push runs on the lane solver.
      log = { ...await run.step(40), physics: run.ready.guided ? 'industrial' : 'rust' }
      const again = run.plc.watch
      assert.ok(Math.abs(again['Main.Count'] - 65) <= 1, 'the program starts again: ' + again['Main.Count'])
      assert.equal(again['Main.Saved'], again['Main.Count'])
      assert.equal(again['Main.Label'], 'init')
      assert.equal(log.checks.at(-1).step, 180)
    } finally { run.close() }

    for (const review of [openWorker(exe), await openBrowserWorld(vite)]) {
      try {
        review.send({ type: 'review', rebind: true, ...start, step: 30, log })
        const seek = await review.receive('frame')
        assert.equal(seek.step, 30)
        review.send({ type: 'branchStart', step: 30 })
        const first = await review.receive('branchFrame')
        assert.equal(first.step, 30)
        assert.equal(first.plc.watch['Main.Count'], atThirty.count)
        assert.equal(first.plc.watch['Main.Saved'], atThirty.saved)
        review.send({ type: 'branchSource', source: online })
        assert.equal((await review.receive('branchFrame')).accepted, true)
        review.send({ type: 'branchAdvance', steps: 1 })
        const { watch: before } = (await review.receive('branchFrame')).plc
        review.send({ type: 'branchAdvance', steps: 29 })
        const last = await review.receive('branchFrame')
        assert.equal(last.step, 60)
        const scans = (last.plc.watch['Main.Count'] - before['Main.Count']) / 10
        assert.ok(Math.abs(scans - 48) <= 1, scans + ' scans in the branch')
        assert.equal(last.plc.watch['Main.Saved'], before['Main.Saved'] + 2 * scans)
      } finally { review.close() }
    }
  } finally {
    await vite.close()
  }
})
