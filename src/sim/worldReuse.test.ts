// Runs in the real browser engine, through the session: a run in the engine kept from the last run, and a run of the
// program the page compiled, must match the same run in a fresh engine that compiled everything itself. The world and
// controller hashes of every recorded second are compared.
import { expect, it } from 'vitest'
import { LocalPlcLink } from '../plc/link/plcLink'
import { feederScene } from './fixtures/oipFeeder'
import { nativePorts } from './nativePlcPlan'
import { readWorldPacket } from './nativeWorldFrame'
import { NativeWorldSession } from './nativeWorldSession'
import type { MainToWorker, WorkerToMain } from './protocol'
import type { RunLog } from './runLog'
import { worldCatalog } from './webWorld'
import { openWorld } from './worldModule'

const source = `VAR_OUTPUT Run : BOOL; Move : BOOL; Block : BOOL; END_VAR
VAR_INPUT Made : DINT; Done : DINT; END_VAR
VAR n : DINT; END_VAR
n := n + 1;
Run := TRUE;
Move := (n MOD 80) < 40;
Block := (n MOD 300) > 250;`
const edited = source.replace('MOD 80', 'MOD 100')
const { scene } = feederScene('oip', 'combined')
const moved = { ...scene, parts: scene.parts.map(p => ({ ...p, position: [p.position[0] + 1, 0, 0] as [number, number, number] })) }

interface Reused { layout: boolean; programs: { kept: number; fromPage: number; compiled: number } }

async function worker() {
  const catalog = await worldCatalog()
  const posted: WorkerToMain[] = []
  let clock = 0
  let opened = 0
  let reused: Reused | undefined
  let world: Awaited<ReturnType<typeof openWorld>> | undefined
  const session: NativeWorldSession = new NativeWorldSession({
    web: true,
    async open() {
      if (world) return
      opened++
      world = await openWorld(bytes => {
        const { message } = readWorldPacket(bytes)
        if (message.type === 'reused') reused = message as unknown as Reused
        return session.receive(bytes)
      }, () => clock)
      world.catalog(catalog)
    },
    async close() { world = undefined },
    recycle() {
      world!.freeRun()
      return true
    },
    programImage(image) { world!.programImage(image) },
    async prepare() { throw Error('Expected the Rust scene compiler') },
    async initialize() { throw Error('Unexpected prepared plan') },
    async legacy() { throw Error('Unexpected handoff') },
    async world(message) { world!.send(message) },
    post(message) { posted.push(message) },
  })
  /** Play 6 s and return what the engine reused and the recording. */
  async function play({ of = scene, program = source, record = true, images }: {
    of?: typeof scene; program?: string; record?: boolean; images?: Uint8Array<ArrayBuffer>[]
  } = {}) {
    posted.length = 0
    reused = undefined
    const commands: MainToWorker[] = [
      { type: 'setDrivenTags', tags: ['Run', 'Move', 'Block'] },
      { type: 'runProgram', nativePorts: nativePorts([new LocalPlcLink(program)]), programImages: images,
        runs: [{ source: program, controller: null, periodSec: 0.01 }] },
    ]
    await session.command({ type: 'start', scene: of, hz: 100, deferStepping: true, recordInputs: record })
    for (const command of commands) await session.command(command)
    await session.command({ type: 'setPaused', paused: true })
    await session.command({ type: 'beginStepping' })
    clock += 10_000
    await session.command({ type: 'step', steps: 600, seq: 1 })
    for (let i = 0; i <= 600; i++) {
      const reply = posted.at(-1)
      if (reply?.type === 'stepped' && reply.seq === 1) break
      world!.pump()
    }
    expect(posted.at(-1)).toMatchObject({ type: 'stepped', steps: 600, seq: 1 })
    expect(posted.filter(m => m.type === 'error')).toEqual([])
    return { reused: reused!, log: record ? (await readRun())! : null }
  }
  async function readRun() {
    await session.command({ type: 'readRun', seq: 2 })
    const reply = posted.at(-1)!
    if (reply.type !== 'runLog') throw Error('Missing run log reply')
    return reply.log as RunLog | null
  }
  return { play, readRun, stop: () => session.command({ type: 'stop' }), get opened() { return opened } }
}

async function fresh(options: { of?: typeof scene; program?: string } = {}) {
  const { log, reused } = await (await worker()).play(options)
  expect(reused).toEqual({ type: 'reused', layout: false, programs: { kept: 0, fromPage: 0, compiled: 1 } })
  expect(log!.checks).toHaveLength(6)
  // The feeder made boxes, so the hashes cover moving cargo.
  expect(new Set(log!.checks.map(c => c.world)).size).toBe(6)
  return log!.checks
}

it('runs again in the engine of the stopped run as in a fresh one, and rebuilds only what changed', async () => {
  const checks = await fresh()
  const checksMoved = await fresh({ of: moved })
  const checksEdited = await fresh({ program: edited })
  expect(checksEdited).not.toEqual(checks)
  const w = await worker()
  const steps = [
    { layout: false, kept: 0, compiled: 1, checks },
    { layout: true, kept: 1, compiled: 0, checks },
    { record: false, layout: true, kept: 1, compiled: 0 },
    { of: moved, layout: false, kept: 1, compiled: 0, checks: checksMoved },
    { program: edited, layout: false, kept: 0, compiled: 1, checks: checksEdited },
    // The layout depends on the signals the program writes, not on its text.
    { layout: true, kept: 0, compiled: 1, checks },
  ]
  for (const { layout, kept, compiled, checks: expected, ...options } of steps) {
    const { reused, log } = await w.play(options)
    expect(reused).toMatchObject({ layout, programs: { kept, fromPage: 0, compiled } })
    if (expected) expect(log!.checks).toEqual(expected)
    await w.stop()
    // Save with replay reads the stopped run until the next Play.
    if (expected) expect((await w.readRun())!.checks).toEqual(expected)
  }
  expect(w.opened).toBe(1)
}, 120_000)

it('runs the program the page compiled as one it compiled itself, and compiles in place of a wrong or damaged one', async () => {
  const checks = await fresh()
  const image = () => new LocalPlcLink(source).programImage()!
  const w = await worker()
  const first = await w.play({ images: [image()] })
  expect(first.reused.programs).toEqual({ kept: 0, fromPage: 1, compiled: 0 })
  expect(first.log!.checks).toEqual(checks)
  // The recording holds the program text and not the image.
  expect(first.log!.inputs.filter(i => 'programImages' in i.input)).toEqual([])
  await w.stop()
  const second = await w.play()
  expect(second.reused.programs).toEqual({ kept: 1, fromPage: 0, compiled: 0 })
  expect(second.log!.checks).toEqual(checks)
  const damaged = image()
  damaged[damaged.length - 4]! ^= 1
  for (const bytes of [damaged, new LocalPlcLink(edited).programImage()!]) {
    const other = await (await worker()).play({ images: [bytes] })
    expect(other.reused.programs).toEqual({ kept: 0, fromPage: 0, compiled: 1 })
    expect(other.log!.checks).toEqual(checks)
  }
}, 120_000)
