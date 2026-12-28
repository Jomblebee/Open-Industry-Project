// Run saved projects through the standalone loader and in the browser build. Their tests check the machines in physical
// units. Both builds have to give the same verdicts, and the ones of the saved run (lib/savedRuns.mjs).
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { createServer } from './lib/cliVite.mjs'
import { lockDownForParts } from './lib/cliLockdown.mjs'
import { declareBuiltIns } from './lib/builtIns.mjs'
import { savedRuns } from './lib/savedRuns.mjs'

const dir = resolve('apps/native/target/native-projects')
const profile = process.argv.includes('--debug') ? 'debug' : 'release'
const exe = resolve('apps/native/target', profile, process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')
mkdirSync(dir, { recursive: true })

function command(args, status = 0) {
  const child = spawnSync(exe, args, { windowsHide: true, encoding: 'utf8', timeout: 120000 })
  if (child.error) throw child.error
  assert.equal(child.status, status, args.join(' ') + '\n' + child.stderr + '\n' + child.stdout.slice(0, 1000))
  return JSON.parse(child.stdout)
}

function save(name, data) {
  const path = join(dir, name)
  writeFileSync(path, data instanceof Uint8Array ? data : JSON.stringify(data))
  return path
}

const saved = savedRuns('projects')
const vite = await createServer()
const load = name => vite.ssrLoadModule('/' + name + '.ts')
try {
  await lockDownForParts(vite)
  const { packages, failures } = await declareBuiltIns(vite)
  assert.deepEqual(failures, [])
  const { loadProject } = await load('scripts/bench-sim/loadProject')
  const { projectToOipBytes } = await load('src/core/project/projectArchive')
  const { PROJECT_VERSION } = await load('src/core/project/project')
  const { feederScene } = await load('src/sim/fixtures/oipFeeder')
  const { testVariant } = await load('src/core/project/testVariants')
  const { validateTestSpec } = await load('src/core/project/projectTest')
  const { openWebProject } = await load('src/sim/webProject')
  const { readWorldPacket } = await load('src/sim/nativeWorldFrame')

  // Message text and optional display metadata vary across the hosts.
  // The run must see the same incidents in the same order on the same steps.
  const verdict = ({ ok, failedAt, satisfiedAt, warning }) => ({ ok, failedAt, satisfiedAt, warning: !!warning })
  const incident = ({ id, kind, cargo, part, t, at, boxes, speed, angle, from, duration, ongoing }) =>
    ({ id, kind, cargo, part, t, at: at?.map(n => n === 0 ? 0 : n), boxes, speed, angle, from, duration, ongoing })
  const plain = value => JSON.parse(JSON.stringify(value))

  async function compare(group, project, specs, args) {
    const web = await openWebProject(new TextEncoder().encode(JSON.stringify({ ...project, tests: specs })))
    const expected = specs.map((_, i) => web.test(i + 1))
    const actual = command(args, expected.every(t => t.ok) ? 0 : 1)
    assert.equal(actual.tests.length, expected.length)
    for (const [index, row] of actual.tests.entries()) {
      const label = group + ': ' + (specs[index].name ?? 'test ' + (index + 1))
      assert.deepEqual(plain(row), plain(expected[index]), label)
      saved.check(label, { checks: row.checks.map(verdict), world: row.final.world, plc: row.final.plc,
        facts: row.facts.map(incident), factsOverflow: row.factsOverflow })
      console.log('PASS', label)
    }
    return actual.tests
  }

  // Use the shipped archives as they are, including their graphical PLC
  // sources, independent controllers and project-owned part libraries.
  for (const file of ['examples/plc/Jam-FBD.oip', 'examples/plc/Gantry-SFC.oip', 'examples/machines/CartonTransfer.oip']) {
    const project = await loadProject(file, packages)
    const web = await openWebProject(readFileSync(file))
    assert.deepEqual(web.summary, command(['--validate-project', file]))
    assert.equal(web.summary.tests, project.tests.length)
    assert.ok(web.summary.tests > 0)
    const results = await compare(file, project, project.tests, ['--test-project', file])
    assert.ok(results.every(row => row.ok), file)
    assert.deepEqual(project.tests.map((_, i) => web.test(i + 1)), results)
    console.log('PASS', file, 'archive validation and saved cases on both targets')
  }

  // Each transferable machine is a complete project with its own PLC.
  for (const file of ['examples/machines/Feeder.oipmachine', 'examples/machines/Receiver.oipmachine']) {
    const web = await openWebProject(readFileSync(file))
    assert.deepEqual(web.summary, command(['--validate-project', file]))
    const expected = command(['--project', file, '--steps', '120'])
    const messages = new Map()
    const run = web.start(packet => {
      const { message } = readWorldPacket(packet)
      messages.set(message.type, message)
    }, { paused: true, recordInputs: true })
    assert.ok(messages.get('ready')?.plc, file)
    run.send({ type: 'step', seq: 1, steps: expected.steps })
    for (let i = 0; i <= expected.steps && !messages.has('stepped'); i++) run.pump()
    assert.equal(messages.get('stepped')?.steps, expected.steps, file)
    run.send({ type: 'readRun', seq: 2 })
    assert.deepEqual(messages.get('runLog')?.log.checks, expected.checks, file)
    run.send({ type: 'stop' })
    console.log('PASS', file, 'independent PLC and world checkpoints on both targets')
  }

  for (const name of ['jam-detect', 'gantry-motion', 'start-stop-motor']) {
    const path = resolve('examples/projects', name)
    const project = await loadProject(path, packages)
    const checks = project.tests
    assert.equal(command(['--validate-project', path]).tests, checks.length)
    const expected = await compare(name, project, checks, ['--test-project', path])
    const bytes = await projectToOipBytes(project)
    const archive = save(name + '.oip', bytes)
    const web = await openWebProject(bytes)
    assert.deepEqual(web.summary, command(['--validate-project', archive]))
    assert.equal(web.summary.tests, checks.length)
    assert.deepEqual(checks.map((_, i) => web.test(i + 1)), expected)
    const snapshot = await openWebProject(new TextEncoder().encode(JSON.stringify(project)))
    assert.deepEqual(snapshot.test(1), expected[0])
    console.log('PASS', name, 'Wasm archive and snapshot verdicts, timings and hashes')
    const run = target => command(['--project', target, '--steps', '120']).checks
    assert.deepEqual(run(archive), run(path))
    if (name !== 'jam-detect') continue
    // Shift the discharge to the floor boundary. The box leaves the guided
    // range while tipping, with the conveyor and PLC still running.
    const edge = structuredClone(project)
    for (const part of edge.scene.parts) part.position[0] += 25
    edge.tests = [{
      name: 'guided line enters free contact', duration: 6, inputs: checks[0].inputs,
      checks: [{ at: 5, tag: 'BeltRun', equals: true }],
    }]
    const edgeBytes = await projectToOipBytes(edge)
    const [crossing] = await compare('line exit', edge, edge.tests, ['--test-project', save('line-exit.oip', edgeBytes)])
    const linked = await openWebProject(edgeBytes)
    assert.deepEqual(linked.test(1), crossing)
    const pulseSteps = [[1, 30], [2, 6, true], [3, 324, false]]
    const start = value => ({ type: 'forceTag', name: 'Start', value })
    const fixed = linked.instance()
    for (const [, steps, value] of pulseSteps) {
      if (value !== undefined) fixed.input(start(value))
      fixed.step(steps)
    }
    const { step, worldHash, plcHash } = fixed.inspect()
    fixed.dispose()
    const messages = new Map()
    const live = linked.start(packet => {
      const { message } = readWorldPacket(packet)
      messages.set(message.type, message)
    }, { paused: true, recordInputs: true })
    assert.equal(messages.get('ready')?.guided, true)
    for (const [seq, steps, value] of pulseSteps) {
      if (value !== undefined) live.send(start(value))
      live.send({ type: 'step', steps, seq })
      for (let i = 0; i <= steps && messages.get('stepped')?.seq !== seq; i++) live.pump()
      assert.equal(messages.get('stepped')?.seq, seq)
    }
    assert.equal(messages.get('worldCapabilities')?.guided, false)
    assert.ok(!messages.has('requiresHost'))
    live.send({ type: 'readRun', seq: 4 })
    assert.deepEqual(messages.get('runLog').log.checks.at(-1), { step, world: worldHash, plc: plcHash })
    live.send({ type: 'stop' })
    // At the 10 ms scan rate this pulse begins and ends between
    // samples at 60 Hz. The test must still see the transition at the scan.
    const source = `VAR n: DINT; END_VAR
      VAR_OUTPUT Pulse: BOOL; END_VAR
      n := n + 1;
      Pulse := n = 2;`
    writeFileSync(join(dir, 'pulse.st'), source)
    const pulse = {
      name: 'one-scan pulse',
      duration: 0.2,
      checks: [
        { eventually: true, tag: 'Pulse', equals: true },
        { tag: 'Pulse', equals: true, lasts: { min: 0.009, max: 0.011 } },
        { always: true, tag: 'Pulse', equals: false },
      ],
    }
    await compare(name, { ...project, stProgram: source }, [pulse],
      ['--project', path, '--program', join(dir, 'pulse.st'), '--test', save('pulse.test.json', pulse)])
    const timer = {
      name: 'TIME literals on a held test input',
      duration: 0.2,
      inputs: [{ at: 0, tag: 'Preset', value: 'T#1m30s' }],
      checks: [
        { at: 0.2, tag: 'Preset', near: 'TIME#90s', tolerance: 'T#1ms' },
        { at: 0.2, tag: 'Preset', min: 'T#89s', max: 'T#91s' },
      ],
    }
    const normalized = validateTestSpec(timer)
    assert.ok(normalized.ok)
    await compare(name, project, [normalized.spec], ['--project', path, '--test', save('timer.test.json', timer)])
    for (const [check, reason] of [
      [{ at: 0, tag: 'Preset', min: 'T#2s', max: 'T#1s' }, /min\/max range/],
      [{ at: 0, probe: { count: {} }, equals: false }, /probe type/],
    ]) {
      const spec = { ...timer, checks: [check] }
      assert.equal(validateTestSpec(spec).ok, false)
      const file = save('invalid.test.json', spec)
      const result = spawnSync(exe, ['--project', path, '--test', file], { windowsHide: true, encoding: 'utf8', timeout: 120000 })
      if (result.error) throw result.error
      assert.equal(result.status, 1)
      assert.match(result.stderr, reason)
    }
    const faults = {
      name: 'device fault windows',
      duration: 6,
      inputs: [{ at: 0.2, tag: 'Start', value: true }, { at: 0.3, tag: 'Start', value: false }],
      faults: [
        { kind: 'sensorStuck', at: 0.3, until: 1.1, part: 'eye', param: 'tag', value: true },
        { kind: 'actuatorDead', at: 0, until: 2, part: 'infeed', param: 'runTag' },
        { kind: 'commsLoss', at: 2.1, until: 2.5, part: 'belt', outputs: 'hold', statusTag: 'Reset' },
      ],
      checks: [
        { at: 1, tag: 'Eye', equals: true },
        { at: 1.5, tag: 'Eye', equals: false },
        { tag: 'Reset', equals: true, lasts: { min: 0.39, max: 0.41 } },
        { at: 1, tag: 'Infeed', equals: true },
        { at: 1.5, probe: { count: {} }, equals: 0 },
        { eventually: true, probe: { count: {} }, min: 1 },
        { always: true, tag: 'JamAlarm', equals: false },
      ],
    }
    await compare(name, project, [faults], ['--project', path, '--test', save('faults.test.json', faults)])
    const variants = [
      { name: 'brief stop', inputs: [{ at: 5.1, tag: 'Stop', value: true }, { at: 5.2, tag: 'Stop', value: false }] },
      { name: 'restart', inputs: [{ at: 3, tag: 'Stop', value: true }, { at: 4, tag: 'Stop', value: false },
        { at: 4, tag: 'Start', value: true }, { at: 4.1, tag: 'Start', value: false }] },
    ]
    const base = checks[0]
    const results = await compare(name + ' variants', project, [base, ...variants.map(variant => testVariant(base, variant, project.simHz ?? 60))],
      ['--test-project', archive, '--case', '1', '--experiment', save('variants.json', variants)])
    assert.deepEqual(variants.map(variant => web.test(1, variant)), results.slice(1))
  }

  // The controller grips a box at full extension, brings it to the
  // origin and releases. The spawner runs only while the arm is extended.
  const { scene: fixture, sink } = feederScene('oip', 'carrying')
  const { packages: definitions, ...scene } = fixture
  scene.parts = scene.parts.filter(p => p.packageId !== sink.id)
  const project = {
    version: PROJECT_VERSION, name: 'Gripper and feed', scene,
    packages: definitions.filter(pkg => pkg.id !== sink.id),
    stProgram: `VAR n: DINT; END_VAR
      VAR_OUTPUT Move: BOOL; Run: BOOL; END_VAR
      n := n + 1;
      Move := n < 54;
      Run := n >= 45 AND n < 90;`,
    tests: [{
      name: 'authored gripper returns with a box',
      duration: 1.2,
      checks: [
        { at: 0.5, probe: { joint: { part: 'p', joint: 'slide' } }, near: 1, tolerance: 0.001 },
        { at: 0.5, probe: { pose: { part: 'picked', axis: 'x' } }, min: 0.99 },
        { at: 0.8, probe: { pose: { part: 'picked', axis: 'x' } }, near: 0, tolerance: 0.01 },
        { at: 1, probe: { count: {} }, min: 2 },
      ],
    }],
  }
  const bytes = await projectToOipBytes(project)
  const result = await compare('gripper', project, project.tests, ['--test-project', save('gripper.oip', bytes)])
  assert.deepEqual((await openWebProject(bytes)).test(1), result[0])
  saved.finish()
} finally { await vite.close() }
