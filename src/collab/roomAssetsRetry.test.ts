// A room naming many models: the page keeps few requests open, and a refused or missing model is asked again until it
// arrives or is reported by name. Fake timers carry the backoff.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { sha256HexOfBytes } from '../core/sha256'
import {
  configureRoomAssets,
  FETCH_ATTEMPTS,
  failedRoomAssets,
  fromRoomEntry,
  MAX_IN_FLIGHT,
  onRoomAssetsArrived,
  onRoomAssetsFailed,
  RETRY_FAILED_MS,
  resetRoomAssetsForTest,
  roomAssetRequestStats,
  roomAssetsArriving,
} from './roomAssets'

const LINK = { base: 'https://collab.test', room: `r-${'1'.repeat(64)}`, token: null }
// the index in the first two bytes, so no two models share bytes
const modelBytes = (i: number): Uint8Array => new Uint8Array(64).map((_, j) => (j === 0 ? i >> 8 : j === 1 ? i & 255 : (i * 31 + j) & 255))

/** the store: hash -> bytes, and how a request for each is answered */
let store: Map<string, Uint8Array>
let answer: (sha: string, n: number) => number
let asked: Map<string, number>
let open: number
let peak: number

beforeEach(() => {
  vi.useFakeTimers()
  resetRoomAssetsForTest()
  store = new Map()
  asked = new Map()
  answer = () => 200
  open = 0
  peak = 0
  vi.stubGlobal('fetch', async (url: string) => {
    const sha = url.split('/').pop()!
    const n = (asked.get(sha) ?? 0) + 1
    asked.set(sha, n)
    open++
    peak = Math.max(peak, open)
    try {
      await new Promise((r) => setTimeout(r, 20)) // a round trip
      const status = answer(sha, n)
      if (status === -1) throw new TypeError('network down')
      const bytes = store.get(sha)
      if (status !== 200 || !bytes) return new Response(null, { status: status === 200 ? 404 : status })
      return new Response(bytes as Uint8Array<ArrayBuffer>, { status: 200 })
    } finally {
      open--
    }
  })
})
afterEach(() => {
  resetRoomAssetsForTest()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

function addModels(n: number): string[] {
  return Array.from({ length: n }, (_, i) => {
    const bytes = modelBytes(i)
    const sha = sha256HexOfBytes(bytes)
    store.set(sha, bytes)
    return sha
  })
}
const readAll = (shas: string[]): unknown[] => shas.map((sha, i) => fromRoomEntry({ id: `glb${i}`, mime: 'model/gltf-binary', room: sha }, `Part ${i}`))

describe('room model requests (roomAssets.ts)', () => {
  it(`a room of 300 models keeps at most ${MAX_IN_FLIGHT} requests open and fetches each hash once`, async () => {
    configureRoomAssets(LINK)
    const shas = addModels(300)
    readAll(shas)
    readAll(shas) // a second read while they are on their way asks for nothing more
    expect(roomAssetsArriving()).toBe(true)
    await vi.advanceTimersByTimeAsync(300 * 20)
    expect(readAll(shas).every((a) => a !== undefined)).toBe(true)
    expect(peak).toBeLessThanOrEqual(MAX_IN_FLIGHT)
    expect(roomAssetRequestStats().peak).toBe(MAX_IN_FLIGHT)
    expect([...asked.values()].every((n) => n === 1)).toBe(true)
    expect(roomAssetsArriving()).toBe(false)
  })

  it('spaces the rebuilds while models are still arriving, and tells the last arrival at once', async () => {
    configureRoomAssets(LINK)
    const shas = addModels(MAX_IN_FLIGHT * 12)
    let rebuilds = 0
    onRoomAssetsArrived(() => rebuilds++)
    readAll(shas)
    // twelve full pools, 20 ms each: 240 ms of arrivals, told at the start and the end rather than twelve times
    await vi.advanceTimersByTimeAsync(300)
    expect(readAll(shas).every((a) => a !== undefined)).toBe(true)
    expect(rebuilds).toBeGreaterThan(0)
    expect(rebuilds).toBeLessThanOrEqual(3)
    const before = rebuilds
    // a late single model is told without the spacing
    const [late] = addModels(MAX_IN_FLIGHT * 12 + 1).slice(-1)
    readAll([late!])
    await vi.advanceTimersByTimeAsync(25)
    expect(rebuilds).toBe(before + 1)
  })

  it('a model refused with 429, 503 or no answer is asked again until it arrives', async () => {
    configureRoomAssets(LINK)
    const shas = addModels(3)
    const refusals = [429, 503, -1]
    answer = (sha, n) => (n <= 2 ? refusals[shas.indexOf(sha)]! : 200)
    let arrivals = 0
    onRoomAssetsArrived(() => arrivals++)
    const warn = vi.spyOn(console, 'warn')
    const error = vi.spyOn(console, 'error')
    readAll(shas)
    await vi.advanceTimersByTimeAsync(10_000)
    expect(readAll(shas).every((a) => a !== undefined)).toBe(true)
    expect(shas.map((s) => asked.get(s))).toEqual([3, 3, 3])
    expect(arrivals).toBeGreaterThan(0)
    expect(failedRoomAssets()).toEqual([])
    // a refusal the retry recovered is not an error: the page says nothing about it
    expect(warn).not.toHaveBeenCalled()
    expect(error).not.toHaveBeenCalled()
  })

  it('waits as long as Retry-After says', async () => {
    configureRoomAssets(LINK)
    const [sha] = addModels(1)
    vi.stubGlobal('fetch', async () => {
      const n = (asked.get(sha!) ?? 0) + 1
      asked.set(sha!, n)
      return n === 1 ? new Response(null, { status: 429, headers: { 'retry-after': '5' } }) : new Response(store.get(sha!) as Uint8Array<ArrayBuffer>)
    })
    readAll([sha!])
    await vi.advanceTimersByTimeAsync(4900)
    expect(asked.get(sha!)).toBe(1)
    await vi.advanceTimersByTimeAsync(200)
    expect(asked.get(sha!)).toBe(2)
  })

  it('a model that never arrives is reported once by the parts that use it, and asked again later', async () => {
    configureRoomAssets(LINK)
    const shas = addModels(4)
    const lost = new Set(shas.slice(0, 2))
    answer = (sha) => (lost.has(sha) ? 429 : 200)
    const reports: string[][] = []
    onRoomAssetsFailed((names) => reports.push(names))
    vi.spyOn(Math, 'random').mockReturnValue(0.5) // the backoff unspread, so both run out of tries together
    readAll(shas)
    for (let s = 0; s < 600 && reports.length === 0; s++) await vi.advanceTimersByTimeAsync(1000)
    expect(shas.slice(0, 2).map((s) => asked.get(s))).toEqual([FETCH_ATTEMPTS, FETCH_ATTEMPTS])
    expect(reports).toEqual([['Part 0: glb0', 'Part 1: glb1']])
    expect(failedRoomAssets()).toEqual(['Part 0: glb0', 'Part 1: glb1'])
    expect(roomAssetsArriving()).toBe(false)
    // a read soon after does not hammer the server; one after RETRY_FAILED_MS asks again, and now it is there
    lost.clear()
    readAll(shas)
    expect(asked.get(shas[0]!)).toBe(FETCH_ATTEMPTS)
    await vi.advanceTimersByTimeAsync(RETRY_FAILED_MS)
    readAll(shas)
    await vi.advanceTimersByTimeAsync(1000)
    expect(readAll(shas).every((a) => a !== undefined)).toBe(true)
    expect(failedRoomAssets()).toEqual([])
  })

  it('a refusal that cannot pass (403) is reported at once', async () => {
    configureRoomAssets(LINK)
    const [sha] = addModels(1)
    answer = () => 403
    const reports: string[][] = []
    onRoomAssetsFailed((names) => reports.push(names))
    readAll([sha!])
    await vi.advanceTimersByTimeAsync(3000)
    expect(asked.get(sha!)).toBe(1)
    expect(reports).toEqual([['Part 0: glb0']])
  })
})
