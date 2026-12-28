// Machine PLCs that stop, start, lose their network and restart, in the desktop and browser builds.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolve } from 'node:path'
import { createServer } from '../../../scripts/lib/cliVite.mjs'
import { lockDownForParts } from '../../../scripts/lib/cliLockdown.mjs'
import { runBoth } from '../../../scripts/lib/worldRun.mjs'

const exe = resolve(import.meta.dirname, '../target/release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')

const source = `PROGRAM Station
VAR_INPUT PeerReady : BOOL; END_VAR
VAR_OUTPUT Ready : BOOL; Count : DINT; END_VAR
Count := Count + 1;
Ready := TRUE;
END_PROGRAM`

test('a machine PLC scans only while it runs, and its peer reads its last value only while connected', {
  timeout: 60000,
}, async () => {
  const vite = await createServer()
  const load = path => vite.ssrLoadModule('/' + path + '.ts')
  try {
    await lockDownForParts(vite)
    const { PROJECT_PLC } = await load('src/core/machinePlc')
    const { sceneToProject } = await load('src/core/project/project')
    const { createPart } = await load('src/core/scene/scene')
    const { SCENE_VERSION } = await load('src/core/types/index')
    const { nativeScene } = await load('src/sim/nativeScene')
    const { plcConfig } = await load('scripts/lib/nativeWorldPlc')

    const line = sceneToProject(
      { version: SCENE_VERSION, parts: [createPart('group', 'cell', [0, 0, 0])] },
      source, 'Line', 10, {
        tasks: [{ name: 'Cycle', intervalMs: 10, priority: 1 }],
        programs: [
          { name: 'Line', type: 'Station', task: 'Cycle' },
          { name: 'Receiver', type: 'Station', task: 'Cycle', machineRoot: 'cell', machinePlc: 'ReceiverPLC' },
        ],
        links: [{ from: 'Receiver.Ready', to: 'Line.PeerReady' }],
      }, undefined, 60,
    )

    const { commands, ports } = plcConfig(line)
    const run = await runBoth(vite, exe, { scene: nativeScene(line.scene, true), hz: 60, commands, ports })
    try {
      assert.ok(run.ready.plc)
      const after = async (steps, action, name = 'ReceiverPLC') => {
        if (action) run.send({ type: 'controlMachinePlc', name, action })
        await run.step(steps)
        const { watch } = run.plc
        return { receiver: watch['Receiver.Count'], line: watch['Line.Count'], ready: watch['Line.PeerReady'] }
      }
      /** Steps last 1/60 s and scans 10 ms, so a phase can hold one scan more or less. */
      const scanned = (count, steps, what) => assert.ok(Math.abs(count - steps / 0.6) <= 1, what + ': ' + count + ' scans')

      const start = await after(12)
      // The first scan follows the first step.
      scanned(start.receiver, 11, 'both run')
      scanned(start.line, 11, 'both run')
      assert.equal(start.ready, true)
      // A command takes effect after the scans of the step under way.
      const stopping = await after(1, 'stop')
      scanned(stopping.receiver - start.receiver, 1, 'the last step before the stop')
      const stopped = await after(12)
      assert.equal(stopped.receiver, stopping.receiver, 'a stopped PLC does not scan')
      scanned(stopped.line - stopping.line, 12, 'the other goes on')
      const started = await after(6, 'start')
      const apart = await after(12, 'disconnect')
      scanned(apart.receiver - started.receiver, 12, 'a PLC without its network goes on')
      const joined = await after(6, 'connect')
      assert.equal(joined.ready, true)
      const restarted = await after(6, 'restart')
      scanned(restarted.receiver, 5, 'a restart clears the count')
      const halting = await after(1, 'stop', PROJECT_PLC)
      const last = await after(6)
      assert.equal(last.line, halting.line, 'the project PLC is stopped')
      scanned(last.receiver - halting.receiver, 6, 'the machine PLC goes on')
      assert.equal(run.log.end, 62)
    } finally { run.close() }
  } finally {
    await vite.close()
  }
})
