// One scene in the desktop and browser builds of the Rust world, given the same messages. Every `step` holds the two
// to the same recorded inputs and checkpoints.
import assert from 'node:assert/strict'
import { openWorker } from '../../apps/native/headless/worker-client.mjs'

/** The browser build with the calls of worker-client.mjs `openWorker`. It never waits: a reply is there after a pump. */
export async function openBrowserWorld(vite, { onFrame, onTagChanges, catalog } = {}) {
  const load = path => vite.ssrLoadModule('/src/' + path + '.ts')
  const [{ openWorld }, { worldCatalog }, { readWorldPacket }] = await Promise.all([
    load('sim/worldModule'), load('sim/webWorld'), load('sim/nativeWorldFrame')])
  const queue = []
  const world = await openWorld(bytes => queue.push(readWorldPacket(bytes)), undefined, { inline: true })
  world.catalog(catalog ?? await worldCatalog())
  let frame
  return {
    send: world.send,
    get frame() { return frame },
    async receive(type) {
      for (let idle = 0; idle < 10000; idle++) {
        for (let next; (next = queue.shift());) {
          const { message, payload } = next
          if (message.type === 'frame') {
            frame = message
            onFrame?.(message, payload)
          }
          const changes = message.type === 'tagChanges' ? message.changes : message.tagChanges
          if (changes) onTagChanges?.(changes)
          if (message.type === type) return message
          if (!['frame', 'alive', 'tagChanges', 'reused'].includes(message.type)) {
            assert.fail('expected ' + type + ', got ' + message.type + ': ' + (message.reason ?? message.message ?? ''))
          }
        }
        world.pump()
      }
      assert.fail('no ' + type)
    },
    close: world.closeModules,
  }
}

/** The plan the engine compiles for a scene, with nothing started. `catalog` replaces the parts catalog. */
export async function compiledPlan(vite, request, { catalog } = {}) {
  const world = await openBrowserWorld(vite, { catalog })
  world.send({ ...request, type: 'plan' })
  return (await world.receive('plan')).plan
}

/**
 * Start `start` (`scene` as sim/nativeScene.ts writes it, `hz`, `commands`, `ports`) in both builds.
 * `catalog` replaces the parts catalog of the browser build, which then runs alone.
 */
export async function runBoth(vite, exe, { commands = [], ...start }, { catalog } = {}) {
  const { NativeWorldFrames, WorldFrameDecoder } = await vite.ssrLoadModule('/src/sim/nativeWorldFrame.ts')
  const frames = new NativeWorldFrames(0)
  const decoder = new WorldFrameDecoder()
  const tags = {}
  let picture
  const browser = await openBrowserWorld(vite, {
    catalog,
    onFrame: (message, payload) => { picture = decoder.accept(frames.frame(structuredClone(message), payload)) },
    onTagChanges: rows => { for (const { tag, value } of rows) tags[tag] = value },
  })
  const hosts = catalog ? [browser] : [openWorker(exe, undefined, undefined, () => {}), browser]
  const close = () => { for (const host of hosts) host.close() }
  const send = message => { for (const host of hosts) host.send(message) }
  /** The same reply from both. Answers the desktop's. */
  const expect = async type => (await Promise.all(hosts.map(host => host.receive(type))))[0]
  let seq = 0
  let stepCount = 0
  let log
  const run = {
    hz: start.hz, send, expect, close,
    /** Messages of the desktop build alone, for what only it answers. */
    desktop: hosts[0],
    get stepCount() { return stepCount },
    get log() { return log },
    /** Every tag at its latest value. */
    get tags() { return tags },
    /** Products with their positions, as the viewport gets them. */
    get frame() { return picture },
    get plc() { return browser.frame.plc },
    /** Each checkpoint, then the state at the last step. This is what a saved run holds. */
    get result() { return { checks: log.checks.map(({ step, world, plc }) => [step, world, plc]), end: [log.end, log.finalWorld] } },
    /** `replies`: messages that come before the steps are done. */
    async step(steps, ...replies) {
      send({ type: 'step', steps, seq: ++seq })
      for (const type of replies) await expect(type)
      assert.equal((await expect('stepped')).steps, steps)
      stepCount += steps
      return run.read()
    },
    async read() {
      send({ type: 'readRun', seq: ++seq })
      const logs = await Promise.all(hosts.map(async host => (await host.receive('runLog')).log))
      log = logs[0]
      for (const other of logs.slice(1)) {
        for (const key of ['end', 'inputs', 'checks', 'finalWorld']) assert.deepEqual(other[key], log[key], 'browser and desktop ' + key)
      }
      return log
    },
  }
  try {
    send({ type: 'compile', ...start, commands: [...commands, { type: 'setPaused', paused: true }], recordInputs: true })
    run.ready = await expect('ready')
    assert.ok(run.ready.compiled)
    return run
  } catch (error) {
    close()
    throw error
  }
}
