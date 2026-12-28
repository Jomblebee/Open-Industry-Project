import { prepareCoreWasm } from '../core/wasmStore'
import type { SdkPart } from '../core/types'
import type { IdlePose } from './idlePose'
import { packageSource, sourceSignature } from './nativeScene'
import { worldCatalog } from './webWorld'
import { openWorld } from './worldModule'

/** A machine to pose alone, with the products its places hold. */
export interface RestAsk {
  part: SdkPart
  near?: SdkPart[]
}
export interface RestUse extends RestAsk {
  presses: number
  steps: number
}
export interface RestUsed {
  moving: boolean
  atRest: boolean
  pose: IdlePose | null
}
export interface RestRequest {
  seq: number
  define: ReturnType<typeof packageSource>[]
  ask?: RestAsk[]
  use?: RestUse[]
  /** parts whose session is over */
  end?: string[]
}
export interface RestReply {
  seq: number
  /** null where a machine has nothing to pose, or the engine cannot build it alone */
  poses: (IdlePose | null)[]
  used: (RestUsed | null)[]
}

interface Answer {
  poses: { pose?: IdlePose | null; reason?: string }[]
  used: (RestUsed | null)[]
}

/** The engine that poses stopped machines (engine/world/src/rest.rs). It holds no running line. */
export class RestEngine {
  private readonly packages = new Map<string, { id: string; signature: string; source: object }>()
  private world?: Promise<(message: object) => Answer>

  async handle(request: RestRequest): Promise<RestReply> {
    const { seq, define, ask = [], use = [], end = [] } = request
    await prepareCoreWasm() // a signature is hashed in Wasm
    const added = define.map(source => ({ id: source.id, signature: sourceSignature(source), source }))
    for (const pkg of added) this.packages.set(pkg.id, pkg)
    try {
      const { poses, used } = await this.send({ ask, use, end }, added)
      poses.forEach(({ reason }, i) => {
        if (reason) console.warn(`No resting pose for ${ask[i]!.part.packageId}: ${reason}`)
      })
      return { seq, poses: poses.map(row => row.pose ?? null), used }
    } catch (error) {
      if (ask.length + use.length <= 1) {
        console.warn('Could not pose a stopped machine', error)
        return { seq, poses: ask.map(() => null), used: use.map(() => null) }
      }
      // One machine stopped the engine. Ask again one at a time, so the others keep their poses.
      const poses: (IdlePose | null)[] = []
      const used: (RestUsed | null)[] = []
      for (const row of ask) poses.push(...(await this.handle({ seq, define: [], ask: [row] })).poses)
      for (const row of use) used.push(...(await this.handle({ seq, define: [], use: [row] })).used)
      return { seq, poses, used }
    }
  }

  private async send(message: Omit<RestRequest, 'seq' | 'define'>, added: Iterable<{ id: string; signature: string; source: object }>) {
    const fresh = !this.world
    const post = await (this.world ??= this.open())
    const packages = [...(fresh ? this.packages.values() : added)]
    try {
      return post({
        type: 'rest', ...message,
        packages: packages.map(({ id, signature }) => ({ id, signature })), sources: packages.map(p => p.source),
      })
    } catch (error) {
      this.world = undefined
      throw error
    }
  }

  private async open() {
    try {
      let reply: Answer | undefined
      const [world, catalog] = await Promise.all([
        openWorld(packet => {
          const size = new DataView(packet.buffer).getUint32(0, true)
          reply = JSON.parse(new TextDecoder().decode(packet.subarray(4, 4 + size)))
        }),
        worldCatalog(),
      ])
      world.catalog(catalog)
      return (message: object) => {
        reply = undefined
        world.send(message)
        if (!reply) throw Error('The engine did not answer')
        return reply
      }
    } catch (error) {
      this.world = undefined
      throw error
    }
  }
}
