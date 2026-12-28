import type { PartPackage } from '../core/parts/partPackage'
import { listPackages } from '../core/parts/partRegistry'
import type { IdlePose, UseSession } from './idlePose'
import { packageSource } from './nativeScene'
import type { RestAsk, RestReply, RestRequest, RestUse, RestUsed } from './restEngine'

/** Machines in one request. An edit made meanwhile waits for at most this many. */
const BATCH = 32
const DT = 1 / 60
/** steps without motion before an operated machine counts as back at its design: some hold still and move again */
const REST_STEPS = 90

type Host = (request: RestRequest) => Promise<RestReply>

function workerHost(): { ask: Host; close: () => void } {
  const worker = new Worker(new URL('./rest.worker.ts', import.meta.url), { type: 'module', name: 'rest-poses' })
  const waiting = new Map<number, { resolve: (r: RestReply) => void; reject: (e: Error) => void }>()
  worker.onmessage = ({ data }: MessageEvent<RestReply | { seq: number; error: string }>) => {
    const asked = waiting.get(data.seq)
    waiting.delete(data.seq)
    if ('error' in data) asked?.reject(Error(data.error))
    else asked?.resolve(data)
  }
  worker.onerror = event => {
    for (const { reject } of waiting.values()) reject(Error(event.message || 'The resting pose worker failed'))
    waiting.clear()
  }
  return {
    ask: request => new Promise((resolve, reject) => {
      waiting.set(request.seq, { resolve, reject })
      worker.postMessage(request)
    }),
    close: () => worker.terminate(),
  }
}

/** Without workers (unit tests) the engine runs here. */
function localHost(): { ask: Host; close: () => void } {
  const engine = import('./restEngine').then(m => new m.RestEngine())
  return { ask: async request => (await engine).handle(request), close: () => {} }
}

/** Asks the engine, in a worker, how stopped machines stand. The page never waits for it. */
export class RestPoses {
  private host?: ReturnType<typeof workerHost>
  private sent = new WeakSet<PartPackage>()
  private readonly queue: { ask: RestAsk; done: (pose: IdlePose | null) => void }[] = []
  private busy = false
  private seq = 0

  /** `first` puts a machine the person just edited ahead of a scene still being posed. */
  pose(ask: RestAsk, first = false): Promise<IdlePose | null> {
    return new Promise(done => {
      if (first) this.queue.unshift({ ask, done })
      else this.queue.push({ ask, done })
      if (!this.busy) {
        this.busy = true
        queueMicrotask(() => void this.drain())
      }
    })
  }

  private async drain() {
    while (this.queue.length) {
      const batch = this.queue.splice(0, BATCH)
      let poses: (IdlePose | null)[] = []
      try {
        poses = (await this.send({ ask: batch.map(row => row.ask) })).poses
      } catch (error) {
        console.warn('Could not work out resting poses', error)
      }
      batch.forEach((row, i) => row.done(poses[i] ?? null))
    }
    this.busy = false
  }

  async use(use: RestUse): Promise<RestUsed | null> {
    return (await this.send({ use: [use] })).used[0] ?? null
  }

  end(id: string): void {
    if (this.host) void this.send({ end: [id] }).catch(() => {})
  }

  private send(request: Omit<RestRequest, 'seq' | 'define'>): Promise<RestReply> {
    this.host ??= typeof Worker === 'undefined' ? localHost() : workerHost()
    // A machine can hold or make another part, so the engine has every definition.
    const added = listPackages().filter(pkg => !this.sent.has(pkg))
    for (const pkg of added) this.sent.add(pkg)
    const host = this.host
    return host.ask({ ...request, seq: this.seq++, define: added.map(packageSource) }).catch(error => {
      // A worker that failed answers nothing more. The next question starts another.
      if (this.host === host) this.reset()
      throw error
    })
  }

  close(): void {
    this.queue.length = 0
    this.reset()
  }

  private reset(): void {
    this.host?.close()
    this.host = undefined
    this.sent = new WeakSet()
  }
}

/** A stopped machine a person operates. The engine keeps it, and each frame asks for the steps since the last. */
export class EngineUse implements UseSession {
  private pending = 0
  private presses = 0
  private still = REST_STEPS
  private home = true
  private waiting = false
  private fresh = false
  private dead = false

  constructor(private readonly engine: RestPoses, private readonly ask: RestAsk, public pose: IdlePose) {}

  press(): void {
    this.presses++
    this.still = 0
  }

  advance(dt: number): boolean {
    // A stalled page must not fast-forward the machine.
    this.pending = Math.min(this.pending + Math.min(dt, 0.1), 0.25)
    const steps = Math.floor(this.pending / DT)
    if (!this.waiting && !this.dead && (steps || this.presses)) {
      this.pending -= steps * DT
      const presses = this.presses
      this.presses = 0
      this.waiting = true
      void this.engine.use({ ...this.ask, presses, steps }).then(used => {
        if (!used) return this.stop()
        this.still = used.moving || this.presses ? 0 : this.still + steps
        this.home = used.atRest
        if (used.moving && used.pose) {
          this.pose = used.pose
          this.fresh = true
        }
      }, () => this.stop()).finally(() => { this.waiting = false })
    }
    const fresh = this.fresh
    this.fresh = false
    return fresh
  }

  private stop() {
    this.dead = true
  }

  /** no question to the engine is open */
  get idle(): boolean {
    return !this.waiting
  }

  get atRest(): boolean {
    return this.dead || (!this.presses && this.home && this.still >= REST_STEPS)
  }

  dispose(): void {
    this.dead = true
    this.engine.end(this.ask.part.id)
  }
}
