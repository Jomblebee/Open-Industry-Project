import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'

it('ships both browser targets with bindings matching the Rust renderer', () => {
  execFileSync(process.execPath, ['scripts/build-renderer.mjs', '--verify-source'])
})

it('installs the editor without the retired scene graph or physics libraries', () => {
  const { packages } = JSON.parse(readFileSync('package-lock.json', 'utf8'))
  const retired = /(?:^|\/)node_modules\/(?:three|three-mesh-bvh|@types\/three|jolt-physics)$/
  // The USD reader's package asks for three as a peer, so npm installs it. The app loads only the reader's worker, which
  // does not use it. Nothing may depend on it, and no other package may ask for it.
  expect(Object.keys(packages).filter(name => retired.test(name))).toEqual(['node_modules/three'])
  const users = Object.entries<Record<string, Record<string, string>>>(packages).filter(([, entry]) =>
    ['dependencies', 'devDependencies', 'optionalDependencies', 'peerDependencies'].some(kind => entry[kind]?.three))
  expect(users.map(([name]) => name)).toEqual(['node_modules/@huggingface/usd-web-viewer'])
  expect(packages['node_modules/@huggingface/usd-web-viewer'].dependencies?.three).toBeUndefined()
})
