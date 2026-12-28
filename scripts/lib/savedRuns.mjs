// Results of earlier runs, kept in engine/world/saved-runs. A check that runs a scene in the desktop and browser builds
// of the Rust world compares both with the saved result, so a change to the physics cannot pass because both moved.
//
// A saved result says only that nothing changed. When a run is meant to end differently, first check the new motion
// against expected values in physical units, then save it:
//
//   OIP_SAVE_RUNS=1 node scripts/native-catalog.mjs
import assert from 'node:assert/strict'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'

const folder = resolve(import.meta.dirname, '../../engine/world/saved-runs')

export function savedRuns(name) {
  const file = resolve(folder, name + '.json')
  const saving = process.env.OIP_SAVE_RUNS === '1'
  const saved = existsSync(file) ? JSON.parse(readFileSync(file, 'utf8')) : {}
  const seen = {}
  return {
    /** `result` is plain data. It has to equal what the run called `key` gave when it was saved. */
    check(key, result) {
      assert.ok(!Object.hasOwn(seen, key), 'Two runs are called ' + key)
      seen[key] = JSON.parse(JSON.stringify(result))
      if (saving) return
      assert.ok(Object.hasOwn(saved, key), key + ' has no saved run. See scripts/lib/savedRuns.mjs')
      assert.deepEqual(seen[key], saved[key], key + ' differs from its saved run')
    },
    /** Call after the last run. `partial`: only some of the cases ran, so the others stay as they are. */
    finish({ partial = false } = {}) {
      const left = Object.keys(saved).filter(key => !Object.hasOwn(seen, key))
      if (!saving) return partial || assert.deepEqual(left, [], 'Saved runs that no case uses')
      const rows = Object.entries(partial ? { ...saved, ...seen } : seen).sort(([a], [b]) => (a < b ? -1 : 1))
      mkdirSync(folder, { recursive: true })
      writeFileSync(file, '{\n' + rows.map(([key, row]) => JSON.stringify(key) + ':' + JSON.stringify(row)).join(',\n') + '\n}\n')
      console.log('Saved', rows.length, 'runs in', file)
    },
  }
}
