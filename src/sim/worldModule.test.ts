import { describe, expect, it } from 'vitest'
import { engineStopped, warmWorldModule } from './worldModule'

const GB = 1024 ** 3

describe('engineStopped', () => {
  const trap = new WebAssembly.RuntimeError('unreachable')

  it('names the panic the engine reported before it trapped', () => {
    const e = engineStopped(trap, 'panicked at /oip/engine/world/src/rig.rs:12:5:\ntoo many rows', 0.5 * GB) as Error
    expect(e.message).toBe('the simulation engine stopped: panicked at /oip/engine/world/src/rig.rs:12:5:\ntoo many rows')
    expect(e.cause).toBe(trap)
    // a trap must stay a trap, so the runner fails instead of moving the project to another host
    expect(e).toBeInstanceOf(WebAssembly.RuntimeError)
  })

  it('names memory when a trap with no message comes near the 4 GB ceiling', () => {
    expect((engineStopped(trap, undefined, 3.9 * GB) as Error).message).toBe('the simulation engine ran out of memory (3.9 of 4 GB in use)')
  })

  it('says it has no message otherwise, with the memory in use', () => {
    expect((engineStopped(trap, undefined, 1.2 * GB) as Error).message).toBe('the simulation engine stopped with no message (unreachable, 1.2 GB of memory in use)')
  })

  it('passes any other error through unchanged', () => {
    const other = new Error('World command failed')
    expect(engineStopped(other, 'x', 0)).toBe(other)
  })

  it('the committed engine hands its panics to the host', async () => {
    const imports = WebAssembly.Module.imports(await warmWorldModule())
    expect(imports.some((i) => i.module === 'world' && i.name === 'fault')).toBe(true)
  })
})
