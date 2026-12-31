// node --test (npm test in server/): what does and does not change the fingerprint.
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { serverFingerprint } from './fingerprint.mjs'

const here = import.meta.dirname
const modules = readdirSync(here).filter((f) => f.endsWith('.mjs') && !f.endsWith('.test.mjs'))

test('every module of the server and the lockfile count, and nothing else does', () => {
  const dir = mkdtempSync(join(tmpdir(), 'oip-fingerprint-'))
  try {
    const files = [...modules, 'package-lock.json']
    for (const f of files) writeFileSync(join(dir, f), readFileSync(join(here, f)))
    const original = serverFingerprint(dir)
    assert.match(original, /^[0-9a-f]{16}$/)
    assert.equal(original, serverFingerprint(), 'a copy elsewhere is the same code')
    for (const f of files) {
      const text = readFileSync(join(dir, f), 'utf8')
      writeFileSync(join(dir, f), text + '\n')
      assert.notEqual(serverFingerprint(dir), original, f)
      writeFileSync(join(dir, f), text.replaceAll('\n', '\r\n'))
      assert.equal(serverFingerprint(dir), original, f + ' with other line endings')
      writeFileSync(join(dir, f), text)
    }
    writeFileSync(join(dir, 'deleted-long-ago.mjs'), 'export {}\n')
    assert.equal(serverFingerprint(dir), original, 'a module nothing imports')
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
