// Run every shipped part, the script examples and the container products in the desktop and browser builds of the Rust
// world. Both have to agree with each other and with the saved run (lib/savedRuns.mjs).
// Pass --containers to run just the library projects.
import { createServer } from './lib/cliVite.mjs'
import { lockDownForParts } from './lib/cliLockdown.mjs'
import { declareBuiltIns } from './lib/builtIns.mjs'
import { bakeFolder } from './lib/projectLibrary.mjs'
import { openWorker } from '../apps/native/headless/worker-client.mjs'
import { savedRuns } from './lib/savedRuns.mjs'
import { runBoth } from './lib/worldRun.mjs'
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { resolve, join } from 'node:path'
import { spawnSync } from 'node:child_process'
import assert from 'node:assert/strict'

const containersOnly = process.argv.includes('--containers')
const dir = resolve('apps/native/target', containersOnly ? 'catalog-containers' : 'catalog')
mkdirSync(dir, { recursive: true })
const exe = resolve('apps/native/target', process.argv.includes('--debug') ? 'debug' : 'release', process.platform === 'win32' ? 'oip-headless.exe' : 'oip-headless')
const saved = savedRuns('catalog')
const vite = await createServer()
const load = name => vite.ssrLoadModule('/src/' + name + '.ts')
try {
  await lockDownForParts(vite)
  const { packages, failures } = await declareBuiltIns(vite)
  assert.deepEqual(failures, [])
  const { getPackage, registerPackage } = await load('core/parts/partRegistry')
  const { definitionsUsedBy } = await load('core/parts/partPackage')
  const { SCENE_VERSION } = await load('core/types/index')
  const { createSdkPart } = await load('core/scene/scene')
  const { PROJECT_VERSION } = await load('core/project/project')
  const { projectToOipBytes } = await load('core/project/projectArchive')
  const { nativeScene } = await load('sim/nativeScene')
  const { canLinkScene } = await load('sim/physicsSignature')
  const { openWebProject } = await load('sim/webProject')
  const { worldCatalog } = await load('sim/webWorld')
  const { buildPackage } = await load('sim/buildPackage')
  const catalog = JSON.parse(new TextDecoder().decode(await worldCatalog())).binding.catalog.contact
  const identities = rows => new Map(rows.map(({ id, signature }) => [id, signature]))
  assert.ok(packages.length > 0)
  assert.equal(catalog.length, packages.length)
  assert.deepEqual(identities(catalog), identities(nativeScene({ version: SCENE_VERSION, parts: [], packages }).packages),
    'Wasm catalog must match the installed definitions')

  async function sourcePart(folder) {
    const { pkg, error } = await bakeFolder(vite, folder)
    assert.ok(pkg, error)
    registerPackage(pkg, true)
    return pkg
  }

  // These products are local packages. The executable has to bind their manifest and script.
  async function containerCases() {
    const cases = []
    for (const [folder, params, pose] of [
      ['drum', { diameter: 0.72, height: 0.69, mass: 188 }, { rotationX: Math.PI / 2 }],
      ['ibc-tote', { mass: 1065 }, { rotationY: Math.PI / 3 }],
      ['tote', { size: '400x300x220', mass: 7.5, color: '#317860' }, { rotationY: -Math.PI / 2 }],
    ]) {
      const pkg = await sourcePart(resolve('src/sim/fixtures/containers', folder))
      // The archive writer expands default parameters. Capture the same
      // inputs on the script host because a tote's shape key includes them.
      cases.push({ pkg, id: pkg.id, product: createSdkPart(pkg, 'unit', [0, 0.8, 0]) })
      const product = createSdkPart(pkg, 'unit', [1.25, 1.4, -0.375])
      Object.assign(product.params, params)
      cases.push({ pkg, id: pkg.id + '-custom', product: { ...product, ...pose } })
    }
    return cases
  }

  /** Dropped upright or on its side, a product ends on the floor and stands still. */
  function verifyAtRest(id, before, after) {
    assert.equal(after.count, 1, id + ' must place one body')
    assert.equal(after.partIds[0], 'unit')
    const [x, y, z, w] = after.quats
    const up = [2 * (x * y + w * z), 1 - 2 * (x * x + z * z), 2 * (y * z - w * x)]
    const reach = up.reduce((sum, axis, i) => sum + Math.abs(axis) * after.halfExtents[i], 0)
    assert.ok(Math.abs(after.positions[1] - reach) < 0.01, id + ' ends ' + (after.positions[1] - reach) + ' m above the floor')
    assert.ok(Math.abs(after.positions[1] - before) < 0.002, id + ' still moves up or down')
  }

  // Each edit also moves a link, so the part no longer matches its catalog entry and is built from its source.
  function editedMachines() {
    return [
      ['box-spawner', 'marker', 'boxesPerMinute', 45, 90],
      ['palletSpawner', 'dropCone', 'palletsPerMinute', 12, 24],
      ['stretch-wrapper', 'eye', 'rpm', 18, 20],
      ['pallet-dispenser', 'colWN', 'capacity', 10, 7],
      ['gantry', 'xCarriage', 'frameLength', 4, 5],
      ['six-axis-robot', 'upperArm', 'speed', 120, 90],
      ['turntable-conveyor', 'leg0', 'rotationSpeedDeg', 20, 25],
      ['flex-conveyor', 'd0', 'length', 8, 9],
    ].map(([name, link, field, initial, replacement]) => {
      const file = path => readFileSync('examples/parts/' + name + '/' + path, 'utf8')
      const manifest = JSON.parse(file('rig.json'))
      const literal = field + ': number = ' + initial
      let source = file('behavior.oips')
      assert.ok(source.includes(literal), 'Missing parameter ' + literal)
      source = source.replace(literal, field + ': number = ' + replacement)
      manifest.id = 'edited.' + name.toLowerCase()
      const { links, joints } = manifest.geometry
      links.find(l => l.name === link).offset[1] += 0.013
      if (name === 'gantry') joints[0].servo.maxVelocity = 3.5
      if (name === 'six-axis-robot') {
        joints[1].min = -2.3
        source = source.replace('param scale: number = 1', 'param scale: number = 0.85')
          .replace('param toolSizeX: number = 0.5', 'param toolSizeX: number = 0.6')
      }
      const pkg = buildPackage(manifest, source)
      registerPackage(pkg, true)
      return { id: pkg.id, pkg }
    })
  }

  const results = []
  const library = await containerCases()
  const cases = []
  if (!containersOnly) {
    for (const pkg of packages) cases.push({ id: pkg.id, pkg, embedded: true })
    cases.push(...editedMachines())
    const root = resolve('examples/oip-script')
    for (const directory of readdirSync(root, { withFileTypes: true })) {
      if (!directory.isDirectory()) continue
      const pkg = await sourcePart(join(root, directory.name))
      cases.push({ id: pkg.id, pkg })
    }
  }
  for (const { pkg, id, product, embedded } of [...cases, ...library]) {
    const part = product ?? { id: 'unit', type: 'part', packageId: pkg.id, params: {}, position: [0, 0.8, 0], rotationY: 0 }
    const scene = { version: SCENE_VERSION, parts: [part] }
    let run
    try {
      // Play includes the spawner's selected product and other dependencies.
      const definitions = definitionsUsedBy(scene.parts, getPackage)
      assert.ok(definitions.includes(pkg), 'missing primary package for ' + id)
      const live = { ...scene, packages: definitions }
      assert.ok(canLinkScene(live), 'scene requires the script worker')
      const sent = nativeScene(live, true)
      assert.equal(!sent.sources, !!embedded, 'only a built-in part is sent without its source')
      run = await runBoth(vite, exe, { scene: sent, hz: 60 })
      await run.step(100)
      const height = run.frame.positions[1]
      await run.step(20)
      if (product) {
        assert.ok(!run.ready.guided, 'library cargo requires contact physics')
        verifyAtRest(id, height, run.frame)
      }
      saved.check(id, run.result)
      const checks = run.log.checks
      const project = { version: PROJECT_VERSION, name: id, simHz: 60, scene, packages: definitions }
      const bytes = await projectToOipBytes(project)
      const linked = (await openWebProject(bytes)).instance({ recordInputs: true })
      try {
        linked.step(120)
        assert.deepEqual(linked.recording().checks, checks, 'browser project file for ' + id)
      } finally { linked.dispose() }
      if (!embedded) {
        const archive = join(dir, id + '.oip')
        writeFileSync(archive, bytes)
        const direct = spawnSync(exe, ['--project', archive, '--steps', '120'],
          { encoding: 'utf8', windowsHide: true, timeout: 10000 })
        if (direct.error) throw direct.error
        if (direct.status !== 0) throw Error(direct.stderr.trim())
        assert.deepEqual(JSON.parse(direct.stdout).checks, checks, 'desktop project file for ' + id)
      }
      results.push({ id, ok: true, physics: run.ready.guided ? 'guided' : 'contact' })
    } catch (error) {
      results.push({ id, ok: false, error: error.message })
      console.error(id, error.message)
    } finally { run?.close() }
  }
  writeFileSync(join(dir, 'results.json'), JSON.stringify(results, null, 2))
  const passed = results.filter(row => row.ok).length
  const counts = containersOnly ? '' : packages.length + ' catalog, ' + (cases.length - packages.length) + ' examples and edited machines, '
  console.log(passed, 'of', results.length, 'cases matched (' + counts + library.length + ' container projects)')
  if (passed !== results.length) process.exitCode = 1

  const { accumulationScene } = await load('sim/fixtures/oipConveyor')
  const { feederScene } = await load('sim/fixtures/oipFeeder')
  const { aimedScene } = await load('sim/fixtures/aimedSensor')

  // Play and Review of a scene whose parts come as source, with partial steps and a seek backwards.
  async function verify(scene, exercise) {
    if (containersOnly) return
    const start = { scene: nativeScene(scene, true), hz: 60 }
    const both = await runBoth(vite, exe, start)
    try {
      assert.equal(both.ready.guided, false)
      async function run(step, tags, driven = false) {
        if (driven) both.send({ type: 'setDrivenTags', tags: Object.keys(tags) })
        if (tags) both.send({ type: 'setTags', tags })
        await both.step(step - both.stepCount)
        return { ...both.tags }
      }
      await exercise(run, both)
      const { log } = both
      saved.check(exercise.name, both.result)
      const review = openWorker(exe)
      try {
        review.send({ type: 'review', rebind: true, ...start, step: log.end, log: { ...log, physics: 'rust' } })
        assert.deepEqual((await review.receive('frame')).checkpoint, log.checks.at(-1))
        const earlier = log.checks.at(-2)
        review.send({ type: 'seek', step: earlier.step })
        assert.deepEqual((await review.receive('frame')).checkpoint, earlier)
      } finally { review.close() }
      console.log('PASS', exercise.name, 'live checkpoints, replay and backward seek')
    } finally { both.close() }
  }

  await verify(accumulationScene('oip', 2, 1), async function accumulation(run, world) {
    assert.equal((await run(1, { Release: false }, true)).Running0, false)
    assert.equal((await run(2)).Running0, true)
    const held = await run(180)
    assert.equal(held.Occupied0, true)
    assert.equal(held.Running0, false)
    assert.equal(held.Running1, true)
    const position = world.frame.positions[0]
    assert.equal((await run(190)).Travel0, held.Travel0)
    const tags = await run(240, { Release: true })
    assert.ok(world.frame.positions[0] > position + 0.23)
    assert.ok(tags.Travel1 > tags.Travel0)
  })

  if (!containersOnly) await verify(aimedScene(getPackage('oip.box')), async function aimedFollower(run) {
    assert.equal((await run(5, { Move: false }, true)).Seen, false)
    assert.equal((await run(6, { Move: true })).Seen, false)
    assert.equal((await run(60)).Seen, true)
    assert.equal((await run(120, { Move: false })).Seen, false)
  })

  await verify(feederScene('oip').scene, async function feeder(run, world) {
    const tags = { Move: true, Run: true, Block: false }
    assert.equal((await run(23, tags, true)).Made, 0)
    assert.equal((await run(34)).Made, 2)
    assert.equal(world.frame.lamps.p.ready, true)
    await run(35, { ...tags, Run: false })
    assert.equal(world.frame.lamps.p.ready, false)
    const blocked = await run(36, { ...tags, Block: true })
    assert.equal(blocked.Made, 3)
    assert.equal(blocked.Done, 2)
    assert.equal((await run(120, { ...tags, Move: false })).Done, 3)
  })

  await verify(feederScene('oip', 'combined').scene, async function combinedFeeder(run) {
    const tags = { Move: true, Run: true, Block: true }
    assert.equal((await run(30, tags, true)).Made, 1)
    const released = await run(31, { ...tags, Block: false })
    assert.equal(released.Made, 2)
    assert.equal(released.Done, 1)
    // Both pieces leave at step 31. The sensor only counted the first one.
    assert.equal((await run(32)).Done, 1)
    assert.ok((await run(120)).Done > 10)
  })

  await verify(feederScene('oip', 'carrying').scene, async function carryingFeeder(run, world) {
    await run(27, { Move: true, Run: false }, true)
    assert.ok(world.frame.positions[0] > 0.99)
    await run(30, { Move: true, Run: true })
    await run(45, { Move: false, Run: true })
    assert.ok(Math.abs(world.frame.positions[0]) < 0.01)
    await run(120, { Move: false, Run: false })
    assert.equal(world.frame.lamps.p.ready, false)
  })
  saved.finish({ partial: containersOnly })
} finally { await vite.close() }
