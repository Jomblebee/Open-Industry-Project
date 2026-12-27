import { describe, expect, it } from 'vitest'
import { createRequestPool } from './requestPool'

const later = (): { promise: Promise<void>; done: () => void } => {
  let done!: () => void
  const promise = new Promise<void>((r) => (done = r))
  return { promise, done }
}
const settle = (): Promise<void> => new Promise((r) => setTimeout(r, 0))

describe('requestPool', () => {
  it('runs at most `max` jobs at once and the rest in the order they came', async () => {
    const pool = createRequestPool(3)
    const gates = Array.from({ length: 8 }, later)
    const started: number[] = []
    const all = gates.map((g, i) =>
      pool.run(async () => {
        started.push(i)
        await g.promise
        return i
      }),
    )
    await settle()
    expect(started).toEqual([0, 1, 2])
    expect(pool.inFlight).toBe(3)
    expect(pool.waiting).toBe(5)
    gates[1]!.done()
    await settle()
    expect(started).toEqual([0, 1, 2, 3])
    for (const g of gates) g.done()
    expect(await Promise.all(all)).toEqual([0, 1, 2, 3, 4, 5, 6, 7])
    expect(pool.peak).toBe(3)
    expect(pool.inFlight).toBe(0)
  })

  it('frees the slot of a job that throws or rejects', async () => {
    const pool = createRequestPool(1)
    await expect(pool.run(() => Promise.reject(new Error('no')))).rejects.toThrow('no')
    await expect(
      pool.run(() => {
        throw new Error('sync')
      }),
    ).rejects.toThrow('sync')
    expect(await pool.run(async () => 7)).toBe(7)
    expect(pool.inFlight).toBe(0)
  })
})
