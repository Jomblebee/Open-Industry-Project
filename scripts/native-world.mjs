// Compile a project, the palletizer demo by default, into the plan the desktop executable embeds. The browser build of
// the Rust world compiles it, so this works before the executable is built.
// --verify runs it in both builds and compares them with each other and with the saved run.
import { createServer } from './lib/cliVite.mjs'
import { lockDownForParts } from './lib/cliLockdown.mjs'
import { declareBuiltIns } from './lib/builtIns.mjs'
import { loadProject } from './lib/projectLibrary.mjs'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { execFileSync } from 'node:child_process'
import assert from 'node:assert/strict'
import console from 'node:console'
import { performance } from 'node:perf_hooks'
import process from 'node:process'
import { cargoBin } from './build-engine.mjs'
import { savedRuns } from './lib/savedRuns.mjs'
import { compiledPlan } from './lib/worldRun.mjs'

const { values: options } = parseArgs({ options: {
  exe: { type: 'string' }, repeat: { type: 'string' }, reference: { type: 'string' },
  input: { type: 'string', multiple: true, default: [] },
  out: { type: 'string' }, project: { type: 'string' }, build: { type: 'boolean' },
  run: { type: 'boolean' }, verify: { type: 'boolean' }, steps: { type: 'string' },
} })
const target = resolve('apps/native/target')
const dest = resolve(options.out ?? (options.project ? target + '/project.world.json' : target + '/palletizer.world.json'))
const executable = options.exe ? resolve(options.exe) : resolve(target, 'release/oip-headless' + (process.platform === 'win32' ? '.exe' : ''))

function runNative(steps, actions = []) {
  const args = ['--steps', String(steps), ...options.input.flatMap(value => ['--input', value]),
    ...actions.flatMap(([step, id]) => ['--use', step + ':' + id])]
  if (options.exe) args.push('--world', dest)
  return JSON.parse(execFileSync(executable, args, { encoding: 'utf8' }))
}

async function browserProject(project, scene) {
  const { projectToOipBytes } = await load('src/core/project/projectArchive')
  const { openWebProject } = await load('src/sim/webProject')
  const archive = await projectToOipBytes({ ...project, packages: scene.packages })
  return openWebProject(archive)
}

// Advance whole ranges in Rust. A CLI input numbered n applies before step n.
function verify(browser, steps, actions = []) {
  const native = runNative(steps, actions)
  const schedule = [
    ...actions.map(([step, partId]) => [step, { type: 'usePart', partId }]),
    ...options.input.map(value => {
      const match = /^(\d+):([^=]+)=(.+)$/.exec(value)
      if (!match) throw Error('Invalid input ' + value)
      return [Number(match[1]), { type: 'fieldInput', name: match[2], value: JSON.parse(match[3]) }]
    }),
  ].sort(([a], [b]) => a - b)
  const run = browser.instance()
  try {
    let at = 0
    let next = 0
    function advance(to) {
      if (to > at) run.step(to - at)
      at = to
    }
    const checks = []
    const start = performance.now()
    for (const { step } of native.checks) {
      while (next < schedule.length && schedule[next][0] <= step) {
        const [before, input] = schedule[next++]
        advance(before - 1)
        run.input(input)
      }
      advance(step)
      const sample = run.inspect()
      checks.push({ step: sample.step, world: sample.worldHash, plc: sample.plcHash })
    }
    const browserMs = performance.now() - start
    assert.deepEqual(checks, native.checks, 'The browser build diverged')
    assert.equal(run.metrics().scans, native.scans, 'The browser build scanned a different number of times')
    if (options.reference && !actions.length) {
      const saved = JSON.parse(readFileSync(options.reference, 'utf8'))
      assert.deepEqual(checks, saved.simulation.checks, 'Browser recording diverged')
    }
    const times = { loadMs: native.loadMs, runMs: native.runMs, browserMs }
    console.log('PASS native and Wasm', { steps, checks: checks.length, scans: native.scans, inputs: schedule.length, ...times })
    return { checks, times }
  } finally { run.dispose() }
}

const vite = await createServer()
const load = src => vite.ssrLoadModule('/' + src + '.ts')
try {
  await lockDownForParts(vite)
  const { failures } = await declareBuiltIns(vite)
  if (failures.length) throw Error(JSON.stringify(failures))
  const { binding: { catalog } } = JSON.parse(readFileSync('engine/world/web/catalog.json', 'utf8'))
  let project
  if (options.project) {
    const result = await loadProject(vite, resolve(options.project))
    if (result.errors) throw Error(result.errors.join('\n'))
    project = result.project
  } else {
    const { createPlcDemoScene } = await load('src/editor/demo/demoScenes')
    const { demoProject } = await load('src/editor/demo/demoAcceptance')
    project = demoProject(createPlcDemoScene())
  }
  const { prepareScene } = await load('src/sim/projectRuntime')
  const { plcConfig } = await load('scripts/lib/nativeWorldPlc')
  const { definitionsUsedBy } = await load('src/core/parts/partPackage')
  const { getPackage } = await load('src/core/parts/partRegistry')
  const { nativeScene } = await load('src/sim/nativeScene')
  const plc = plcConfig(project)
  const { scene, hz } = prepareScene(project)
  scene.packages = definitionsUsedBy(scene.parts, getPackage)
  const compiled = await compiledPlan(vite, { scene: nativeScene(scene, true), hz, commands: plc?.commands ?? [], ports: plc?.ports })
  compiled.plc = plc
  const data = JSON.stringify({ ...compiled, binding: { scene: nativeScene(scene), catalog } })
  mkdirSync(dirname(dest), { recursive: true })
  if (!existsSync(dest) || readFileSync(dest, 'utf8') !== data) writeFileSync(dest, data)
  const parts = compiled.parts ?? []
  console.log('Compiled', dest, { parts: parts.length, physics: compiled.guided ? 'guided' : 'contact',
    bodies: compiled.layout?.bodies.length, products: compiled.layout?.stock.length ?? compiled.guided.spec.authored.length })
  if (!options.exe && (options.build || options.run || options.verify)) {
    execFileSync(cargoBin, ['build', '--manifest-path', 'apps/native/Cargo.toml', '--locked', '--release', '-p', 'oip-headless'],
      { stdio: 'inherit', env: { ...process.env, OIP_BUILTIN_WORLD: dest } })
    console.log('Built', executable)
  }
  const demoSteps = 90 * hz
  const steps = Number(options.steps ?? demoSteps)
  if (options.verify) {
    const repeat = Number(options.repeat ?? 1)
    if (!Number.isSafeInteger(repeat) || repeat < 1) throw Error('Expected a positive run count')
    const browser = await browserProject(project, scene)
    const samples = Array.from({ length: repeat }, () => verify(browser, steps))
    if (repeat > 1) {
      const median = key => {
        const a = samples.map(s => s.times[key]).sort((a, b) => a - b)
        return (a[Math.floor((repeat - 1) / 2)] + a[Math.floor(repeat / 2)]) / 2
      }
      console.log('Median', { repeat, ...Object.fromEntries(Object.keys(samples[0].times).map(key => [key, median(key)])) })
    }
    if (!options.project && !options.input.length) {
      const button = tag => parts.find(p => p.kind === 'button' && p.params.tag === tag).id
      const gate = parts.find(p => p.ops?.some(op => op.kind === 'gate')).id
      const operated = verify(browser, 180, [[5, button('Start')], [61, button('Stop')], [75, button('EStop')],
        [102, button('EStop')], [130, gate], [158, gate]])
      const saved = savedRuns('palletizer')
      if (steps === demoSteps) saved.check('the demo', samples[0].checks)
      saved.check('the demo with its controls used', operated.checks)
      saved.finish({ partial: steps !== demoSteps })
    }
  } else if (options.run) {
    const { checks, ...stats } = runNative(steps)
    console.log({ ...stats, last: checks.at(-1) })
  }
} finally { await vite.close() }
