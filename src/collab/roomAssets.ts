// A ROOM's part assets, kept on the collab server by hash (server/assets.mjs; docs/part-sources.md "Rooms").
//
// An embedded asset is written to the room's Yjs document as its hash, `{ ..., room: <sha256> }` in place of
// `data`, and its bytes go to the server's asset store once; a peer fetches each hash once and caches it. As base64
// in the document, every peer would download it with the room, the document would keep it for good, and a script
// edit would re-send the model.
//
// Both directions stay SYNCHRONOUS for the schema (collab/schema.ts), because a package is written inside a scene
// transaction and read by docToScene:
//   - writing: the hash is computed here (cached by the base64 text) and the upload is queued, retried until it
//     lands. A peer that asks before it has landed gets a 404 and tries again. The queue is in memory, so a tab
//     closed before it empties leaves the room naming bytes the server never got: {@link roomUploadsPending} lets
//     the page ask before leaving, and {@link setLocalAssetSource} lets the browser the room was shared from send
//     them again from its own project.
//   - reading: an entry whose bytes are here becomes `data` again, exactly as it was written (a `sha256` field only
//     if the writer's asset had one), so a package reads back equal on every peer. One whose bytes are not here yet
//     is fetched, and the package is left out until they arrive ({@link onRoomAssetsArrived} says when): the bridge
//     already copes with a part whose package comes later.
//
// Every request goes through one pool of MAX_IN_FLIGHT (requestPool.ts). A fetch refused for a while (429, 5xx, offline) or not there yet (404, an
// upload still on its way) is asked again with backoff. One that still fails after FETCH_ATTEMPTS is reported by name
// ({@link onRoomAssetsFailed}) and asked again by a later read, once RETRY_FAILED_MS have passed.
//
// Unconfigured (no room, a test, a room opened offline), nothing changes: assets stay embedded both ways.

import { base64ToBytes, bytesToBase64 } from '../core/parts/partAssets'
import { sha256HexOfBytes } from '../core/sha256'
import { createRequestPool } from './requestPool'

/** Requests this page keeps open to the asset store at once. A small number makes a large room slower: every group of
 *  arrivals rebuilds the scene, and a busy page is late to ask for the next. With 763 models on a fast connection the
 *  parts were ready in about 20 s at 64 and 4 s at 250. A server that allows fewer refuses the rest, and those are
 *  asked for again. */
export const MAX_IN_FLIGHT = 250
/** tries for one model before it is reported as failed; with the backoff below about three and a half minutes */
export const FETCH_ATTEMPTS = 12
/** ms before a read asks again for a model that failed */
export const RETRY_FAILED_MS = 60_000
/** ms a burst of failures is gathered for, so a room that lost many models says so once */
const FAILED_NOTICE_MS = 2000

/** Where a room's assets live, and the proof this client may add to them (null for a viewer). */
export interface RoomAssetLink {
  /** http(s) origin of the collab server */
  base: string
  /** the room's document name, `r-<sha256(secret)>` */
  room: string
  /** the room's edit secret, or null on a view link */
  token: string | null
}

/** The http(s) origin of a collab server given its WebSocket URL. */
export function assetBaseFor(wsUrl: string): string {
  return wsUrl.replace(/^ws(s?):\/\//, 'http$1://').replace(/\/+$/, '')
}

let link: RoomAssetLink | null = null
// Whether the server has an asset store. The web app deploys on every push and the collab server by hand, so a build
// can meet a server without one: until a probe says it is there, an editor keeps embedding (always readable), and
// nothing is written that a peer could never fetch.
let storeReady = false
let probe = 0
const bytesBySha = new Map<string, Uint8Array>()
// the hash of a base64 text this client wrote, so a package re-written every scene change hashes its model once
const SHA_CACHE_MAX = 128
const shaByData = new Map<string, string | null>()
// the base64 text of each hash this client holds, so reading a room back does not re-encode a model every time
const dataBySha = new Map<string, string>()
const fetching = new Set<string>()
const uploading = new Set<string>()
let pool = createRequestPool(MAX_IN_FLIGHT)
// the parts and asset ids that name each hash still being fetched, so a failure can say which models are missing
const namesBySha = new Map<string, Set<string>>()
// when each hash that ran out of tries failed
const failedAt = new Map<string, number>()
const failedListeners = new Set<(names: string[]) => void>()
const newlyFailed = new Set<string>()
let failedTimer: ReturnType<typeof setTimeout> | null = null
const listeners = new Set<() => void>()
const refusedListeners = new Set<(status: number) => void>()
/** assets this browser holds outside the room: the project the room was shared from */
let localSource: (() => Iterable<unknown>) | null = null
// One notify per burst of arrivals: each listener re-reads every package and re-applies the scene, so joining a room
// with N models would otherwise rebuild N times. A timer, not a microtask, so arrivals that land while a rebuild runs
// join the next one. While more models are still coming, the next notify waits ARRIVAL_SPACING times as long as the
// last one took, and at least MIN_ARRIVAL_GAP_MS, so a large room does not spend its loading time rebuilding. The last
// arrival is told at once.
const ARRIVAL_SPACING = 4
const MIN_ARRIVAL_GAP_MS = 250
let notifyTimer: ReturnType<typeof setTimeout> | null = null
let notifyDue = 0
let lastNotifyEnd = -Infinity
let lastNotifyCost = 0
const arrivingListeners = new Set<() => void>()
let arrivingTimer: ReturnType<typeof setTimeout> | null = null

function runArrived(): void {
  notifyTimer = null
  const start = performance.now()
  for (const cb of listeners) cb()
  lastNotifyEnd = performance.now()
  lastNotifyCost = lastNotifyEnd - start
}

function notifyArrived(): void {
  // nothing left to fetch: tell now, so the last parts appear without waiting
  const at = fetching.size === 0 ? 0 : lastNotifyEnd + Math.max(MIN_ARRIVAL_GAP_MS, ARRIVAL_SPACING * lastNotifyCost)
  const wait = Math.max(0, at - performance.now())
  if (notifyTimer !== null) {
    if (wait >= notifyDue - performance.now()) return
    clearTimeout(notifyTimer)
  }
  notifyDue = performance.now() + wait
  notifyTimer = setTimeout(runArrived, wait)
}

/** Point the store at a room (or at nothing). Cached bytes survive, since they are named by content. */
export function configureRoomAssets(next: RoomAssetLink | null): void {
  link = next
  storeReady = false
  const mine = ++probe
  if (!next?.token) return // a viewer writes nothing, so it never needs to know
  // every answer from the store carries X-Oip-Asset-Store (exposed to a cross-origin page); a server without the
  // route answers without it, or without CORS at all (the fetch rejects), and the editor keeps embedding
  void pool
    .run(() => fetch(`${next.base}/assets/${'0'.repeat(64)}`, { method: 'HEAD' }))
    .then((res) => {
      if (mine === probe && res.headers.get('x-oip-asset-store') === '1') storeReady = true
    })
    .catch(() => {})
}

/** Hear when fetched bytes arrive, so packages left out for want of them can be read again. */
export function onRoomAssetsArrived(cb: () => void): () => void {
  listeners.add(cb)
  return () => listeners.delete(cb)
}

/**
 * Is a model the room names still being fetched? A package waiting for one is left out of the room's read, so a check
 * of the scene meanwhile finds its parts without a definition.
 */
export function roomAssetsArriving(): boolean {
  return fetching.size > 0
}

/** Hear when {@link roomAssetsArriving} may have changed. Told on a timer, since a fetch starts inside a room read. */
export function onRoomAssetsArriving(cb: () => void): () => void {
  arrivingListeners.add(cb)
  return () => arrivingListeners.delete(cb)
}

function notifyArriving(): void {
  if (arrivingTimer !== null) return
  arrivingTimer = setTimeout(() => {
    arrivingTimer = null
    for (const cb of arrivingListeners) cb()
  }, 0)
}

/** Is a model this client wrote into the room still on its way to the server? Leaving now would strand its hash. */
export function roomUploadsPending(): boolean {
  return uploading.size > 0
}

/** Hear when the server refuses an upload for good (too large, say): no peer will ever get those bytes. */
export function onRoomAssetRefused(cb: (status: number) => void): () => void {
  refusedListeners.add(cb)
  return () => refusedListeners.delete(cb)
}

/**
 * Where to look for bytes the room names and the server does not have: the assets of the project this browser
 * shared the room from. Read only when a fetch misses, since finding a hash means hashing them.
 */
export function setLocalAssetSource(source: (() => Iterable<unknown>) | null): void {
  localSource = source
}

/** Find `sha` among the local source's assets. Found, its bytes are cached like fetched ones. */
function haveLocally(sha: string): boolean {
  if (!localSource) return false
  for (const asset of localSource()) {
    const a = asset as { data?: unknown; sha256?: unknown } | null
    if (typeof a?.data !== 'string' || a.data === '') continue
    if (typeof a.sha256 === 'string' && a.sha256 !== sha) continue // says it is other bytes: not worth hashing
    if (shaOf(a.data) === sha) return true
  }
  return false
}

const pause = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms))

/** ms to wait after try `attempt`: doubling from half a second to 30 s, spread by a quarter either way so the models
 *  refused together do not come back together. A server's Retry-After wins. */
function backoff(attempt: number, retryAfter: number | null): number {
  if (retryAfter !== null) return retryAfter
  return Math.min(30_000, 500 * 2 ** attempt) * (0.75 + Math.random() * 0.5)
}

/** Retry-After in ms (seconds only; a date is ignored), capped at a minute. */
function retryAfterOf(res: Response): number | null {
  const header = res.headers.get('retry-after')
  const s = header === null ? NaN : Number(header)
  return Number.isFinite(s) && s >= 0 ? Math.min(60_000, s * 1000) : null
}

/** A status worth asking again for: no answer, not there yet, refused for a while, or a server error. */
const passing = (status: number): boolean => status === 0 || status === 404 || status === 408 || status === 429 || status >= 500

/** GET a hash through the pool. The body is read before the slot is let go, since an open body is an open request. */
function getAsset(base: string, sha: string): Promise<{ status: number; bytes?: Uint8Array; retryAfter: number | null }> {
  return pool.run(async () => {
    const res = await fetch(`${base}/assets/${sha}`)
    if (!res.ok) {
      void res.body?.cancel().catch(() => {})
      return { status: res.status, retryAfter: retryAfterOf(res) }
    }
    return { status: res.status, bytes: new Uint8Array(await res.arrayBuffer()), retryAfter: null }
  })
}

const namesOf = (sha: string): string[] => {
  const names = namesBySha.get(sha)
  return names && names.size > 0 ? [...names] : [`model ${sha.slice(0, 12)}`]
}

function noteFailed(sha: string): void {
  failedAt.set(sha, Date.now())
  newlyFailed.add(sha)
  if (failedTimer !== null) return
  failedTimer = setTimeout(() => {
    failedTimer = null
    const fresh = [...newlyFailed].some((s) => failedAt.has(s))
    newlyFailed.clear()
    if (!fresh) return
    const names = failedRoomAssets()
    for (const cb of failedListeners) cb(names)
  }, FAILED_NOTICE_MS)
}

/**
 * Hear when models the room names could not be fetched after every try. Told once per burst of failures, with the
 * names of the parts and assets that use every model failed so far, so the last message is the whole list. The
 * parts that use them stay out until a later read fetches them.
 */
export function onRoomAssetsFailed(cb: (names: string[]) => void): () => void {
  failedListeners.add(cb)
  return () => failedListeners.delete(cb)
}

/** The names of the models that failed and have not arrived since, sorted. */
export function failedRoomAssets(): string[] {
  return [...failedAt.keys()].flatMap(namesOf).sort((a, b) => a.localeCompare(b))
}

/** How the request pool has run, for the load measurements and the tests. */
export function roomAssetRequestStats(): { inFlight: number; waiting: number; peak: number } {
  return { inFlight: pool.inFlight, waiting: pool.waiting, peak: pool.peak }
}

async function upload(sha: string, bytes: Uint8Array): Promise<void> {
  if (uploading.has(sha)) return
  uploading.add(sha)
  try {
    // keep trying while this client is still in a room it may edit: a peer is waiting on these bytes
    for (let attempt = 0; link?.token; attempt++) {
      const { base, room, token } = link
      try {
        const head = await pool.run(() => fetch(`${base}/assets/${sha}`, { method: 'HEAD' }))
        if (head.ok) return
        const res = await pool.run(async () => {
          const r = await fetch(`${base}/assets/${sha}`, {
            method: 'PUT',
            body: bytes as Uint8Array<ArrayBuffer>,
            headers: { authorization: `Bearer ${token}`, 'x-oip-room': room, 'content-type': 'application/octet-stream' },
          })
          return { ok: r.ok, status: r.status, text: r.ok ? '' : await r.text().catch(() => '') }
        })
        if (res.ok) return
        // refused for good (not an editor, too large, not these bytes): retrying cannot help
        if (res.status === 400 || res.status === 403 || res.status === 413) {
          console.warn(`[room assets] the server refused ${sha.slice(0, 12)}: ${res.status} ${res.text}`)
          for (const cb of refusedListeners) cb(res.status)
          return
        }
      } catch {
        /* offline or the server restarting: try again */
      }
      await pause(backoff(attempt + 1, null))
    }
  } finally {
    uploading.delete(sha)
  }
}

async function fetchAsset(sha: string): Promise<void> {
  if (fetching.has(sha) || bytesBySha.has(sha) || !link) return
  fetching.add(sha)
  failedAt.delete(sha)
  notifyArriving()
  try {
    // an upload may still be on its way from the peer that wrote the hash, and a server may refuse for a while: both
    // are asked again, with backoff, up to FETCH_ATTEMPTS times
    for (let attempt = 0; link; attempt++) {
      let status = 0
      let retryAfter: number | null = null
      try {
        const got = await getAsset(link.base, sha)
        status = got.status
        retryAfter = got.retryAfter
        if (got.bytes) {
          if (sha256HexOfBytes(got.bytes) !== sha) {
            console.warn(`[room assets] ${sha.slice(0, 12)}: the server sent other bytes`)
            noteFailed(sha)
            return
          }
          bytesBySha.set(sha, got.bytes)
          namesBySha.delete(sha)
          notifyArrived()
          return
        }
        // the server never got them (the tab that wrote the hash closed first): this browser may still hold them
        if (status === 404 && attempt === 0 && haveLocally(sha)) {
          namesBySha.delete(sha)
          notifyArrived()
          if (link?.token) void upload(sha, bytesBySha.get(sha)!)
          return
        }
      } catch {
        /* offline: try again */
      }
      if (!link) return
      if (!passing(status) || attempt + 1 >= FETCH_ATTEMPTS) {
        console.warn(`[room assets] ${sha.slice(0, 12)} did not load after ${attempt + 1} tries (last answer ${status || 'none'})`)
        noteFailed(sha)
        return
      }
      await pause(backoff(attempt, retryAfter))
    }
  } finally {
    fetching.delete(sha)
    if (fetching.size === 0 && notifyTimer !== null) notifyArrived()
    notifyArriving()
  }
}

function shaOf(data: string): string | null {
  let sha = shaByData.get(data)
  if (sha !== undefined) return sha
  const bytes = base64ToBytes(data)
  // only canonical base64, so the entry reads back as exactly this text
  sha = bytes !== null && bytesToBase64(bytes) === data ? sha256HexOfBytes(bytes) : null
  if (sha !== null && bytes !== null) {
    bytesBySha.set(sha, bytes)
    dataBySha.set(sha, data)
  }
  if (shaByData.size >= SHA_CACHE_MAX) shaByData.delete(shaByData.keys().next().value!)
  shaByData.set(data, sha)
  return sha
}

/**
 * An asset as the room document holds it: an embedded one as its hash (its bytes queued for the store) when this
 * client is an editor of a configured room; anything else unchanged.
 */
export function toRoomEntry<A>(asset: A): A {
  const a = asset as { data?: unknown } & Record<string, unknown>
  if (!link?.token || !storeReady || typeof a?.data !== 'string' || a.data === '') return asset
  const sha = shaOf(a.data)
  if (sha === null) return asset
  void upload(sha, bytesBySha.get(sha)!)
  const { data: _data, ...rest } = a
  return { ...rest, room: sha } as A
}

/**
 * An asset as the app holds it, from its room entry (`owner` names the part it belongs to, for a failure message): a hashed one with its bytes back in `data` when they are here,
 * or undefined when they are not yet (they are being fetched; {@link onRoomAssetsArrived} fires when they land). Any
 * other entry is returned unchanged.
 */
export function fromRoomEntry<A>(entry: A, owner?: string): A | undefined {
  const e = entry as { room?: unknown; id?: unknown } & Record<string, unknown>
  if (typeof e?.room !== 'string') return entry
  const bytes = bytesBySha.get(e.room)
  if (bytes === undefined) {
    const sha = e.room
    if (!/^[0-9a-f]{64}$/.test(sha)) return undefined
    const name = [owner, typeof e.id === 'string' ? e.id : null].filter(Boolean).join(': ')
    if (name !== '') {
      let names = namesBySha.get(sha)
      if (!names) namesBySha.set(sha, (names = new Set()))
      names.add(name)
    }
    const failed = failedAt.get(sha)
    if (failed === undefined || Date.now() - failed >= RETRY_FAILED_MS) void fetchAsset(sha)
    return undefined
  }
  let data = dataBySha.get(e.room)
  if (data === undefined) {
    data = bytesToBase64(bytes)
    dataBySha.set(e.room, data)
  }
  const { room: _room, ...rest } = e
  return { ...rest, data } as A
}

/** For tests: forget every cached byte, hash and in-flight request. */
export function resetRoomAssetsForTest(): void {
  link = null
  storeReady = false
  probe++
  bytesBySha.clear()
  shaByData.clear()
  dataBySha.clear()
  fetching.clear()
  uploading.clear()
  pool = createRequestPool(MAX_IN_FLIGHT)
  namesBySha.clear()
  failedAt.clear()
  failedListeners.clear()
  newlyFailed.clear()
  if (failedTimer !== null) clearTimeout(failedTimer)
  failedTimer = null
  listeners.clear()
  refusedListeners.clear()
  localSource = null
  if (notifyTimer !== null) clearTimeout(notifyTimer)
  notifyTimer = null
  notifyDue = 0
  lastNotifyEnd = -Infinity
  lastNotifyCost = 0
  arrivingListeners.clear()
  if (arrivingTimer !== null) clearTimeout(arrivingTimer)
  arrivingTimer = null
}
