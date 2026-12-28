// libplctag, the EtherNet/IP library that the desktop app loads (apps/native/src/services/clients/eip.rs).
// One pinned release for each platform. Each archive is checked against its SHA-256 before anything is unpacked,
// because the app loads this native code. To change the version, change the hashes with it.
//
// Each archive has the library, which goes into the app, and ab_server, libplctag's own Logix simulator, which
// only the tests run. The library is used under the MPL-2.0.
import { createHash } from 'node:crypto'
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { inflateRawSync } from 'node:zlib'
import { download } from './nativeDownload.mjs'

export const version = '2.7.4'
const release = `https://github.com/libplctag/libplctag/releases/download/v${version}/libplctag_${version}_`
const license = {
  url: `https://raw.githubusercontent.com/libplctag/libplctag/v${version}/LICENSE-1.MPL`,
  sha256: 'fab3dd6bdab226f1c08630b1dd917e11fcb4ec5e1e020e2c16f83a0a13863e85',
}

const PLATFORMS = {
  'win32-x64': {
    archive: 'windows_x64_tools.zip', library: 'plctag.dll', server: 'ab_server.exe',
    sha256: '03267689c0600f9c211e3d3b88b0417256db9893a6ac70caa330219063f8c2b7',
  },
  'linux-x64': {
    archive: 'ubuntu_x64_tools.zip', library: 'libplctag.so', server: 'ab_server',
    sha256: '96a587f6ac91aabbd1b44853b5735e5317bc144186a9f4a59fb2bcbcf7e83e09',
  },
  'darwin-arm64': {
    archive: 'macos_aarch64_tools.zip', library: 'libplctag.dylib', server: 'ab_server',
    sha256: '0040e8c5b1f5122947884a48dc0476d4914738bdea1d2611d6c6e0fe405ecedc',
  },
  'darwin-x64': {
    archive: 'macos_x64_tools.zip', library: 'libplctag.dylib', server: 'ab_server',
    sha256: '418a04032707d6d0998b9d5f43f0441dbe9468f0f357bc7d223738142bc651c6',
  },
}
const notice = 'LICENSE-libplctag.txt'

function platformSpec() {
  const key = `${process.platform}-${process.arch}`
  const spec = PLATFORMS[key]
  if (!spec) throw Error(`libplctag has no pinned build for ${key} (there are: ${Object.keys(PLATFORMS).join(', ')}).`)
  return spec
}

/** The files that stagePlctag puts beside the program. */
export const plctagFiles = () => [platformSpec().library, notice]

async function verified(url, sha256) {
  const bytes = await download(url)
  const hash = createHash('sha256').update(bytes).digest('hex')
  if (hash !== sha256) throw Error(`${url}: the SHA-256 is ${hash}, expected ${sha256}`)
  return bytes
}

/** The files of a zip archive with these names, whichever folder they are in. */
export function unzip(zip, names) {
  const files = new Map()
  // The directory's end record is in the last 64 KiB and has a comment of any length behind it.
  let end = zip.length - 22
  while (end >= 0 && zip.readUInt32LE(end) !== 0x06054b50) end--
  if (end < 0) throw Error('Not a zip archive')
  let at = zip.readUInt32LE(end + 16)
  for (let left = zip.readUInt16LE(end + 10); left > 0; left--) {
    if (zip.readUInt32LE(at) !== 0x02014b50) throw Error('Damaged zip directory')
    const method = zip.readUInt16LE(at + 10)
    const packed = zip.readUInt32LE(at + 20)
    const size = zip.readUInt32LE(at + 24)
    const nameLength = zip.readUInt16LE(at + 28)
    const local = zip.readUInt32LE(at + 42)
    const name = zip.toString('utf8', at + 46, at + 46 + nameLength).replace(/^.*\//, '')
    at += 46 + nameLength + zip.readUInt16LE(at + 30) + zip.readUInt16LE(at + 32)
    if (!names.includes(name)) continue
    const start = local + 30 + zip.readUInt16LE(local + 26) + zip.readUInt16LE(local + 28)
    const data = zip.subarray(start, start + packed)
    if (method !== 0 && method !== 8) throw Error(`${name}: zip method ${method} is not supported`)
    const bytes = method === 0 ? Buffer.from(data) : inflateRawSync(data)
    if (bytes.length !== size) throw Error(`${name}: unpacked to the wrong size`)
    files.set(name, bytes)
  }
  return files
}

/** The folder with the library, its license and ab_server, downloaded on first use. */
export async function plctagSdk(target) {
  const spec = platformSpec()
  const sdk = join(target, 'libplctag-' + version)
  if (existsSync(sdk)) return sdk
  const files = unzip(await verified(release + spec.archive, spec.sha256), [spec.library, spec.server])
  files.set(notice, await verified(license.url, license.sha256))
  mkdirSync(target, { recursive: true })
  // The folder gets its name last, so a folder with that name is complete.
  const temp = mkdtempSync(join(target, 'libplctag-download-'))
  try {
    for (const name of [spec.library, spec.server, notice]) {
      if (!files.has(name)) throw Error(`${spec.archive} has no ${name}`)
      writeFileSync(join(temp, name), files.get(name))
      if (name !== notice) chmodSync(join(temp, name), 0o755)
    }
    renameSync(temp, sdk)
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
  return sdk
}

/** Put the library and its license into the folder of the program. */
export function stagePlctag(sdk, folder) {
  for (const name of plctagFiles()) copyFileSync(join(sdk, name), join(folder, name))
}

// `node scripts/lib/nativePlctag.mjs` fetches it for the Rust tests.
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  console.log(await plctagSdk(resolve(import.meta.dirname, '../../apps/native/target')))
}
