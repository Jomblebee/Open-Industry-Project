// Finds what Dependabot cannot see: the native libraries that our own scripts download, the USD reader copied into
// vendor/, and Rust crates in any lockfile that have a known vulnerability. upstream.yml runs it every week and keeps
// one GitHub issue with the result.
//
//   node scripts/check-upstream.mjs                        print what is behind
//   node scripts/check-upstream.mjs --cargo-audit <file>   also check the Rust lockfiles with this cargo-audit
//   node scripts/check-upstream.mjs --issue <login>        also open, update or close the issue, assigned to <login>
//   node scripts/check-upstream.mjs --pretend libplctag=2.7.3   as if we had that version, to try the check
//
// Exits with 0 when it could check everything, whatever it found. A lookup that fails is an error, so a broken check
// is never read as "up to date".
/* global process, console, URL */
import { execFile, execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs, promisify } from 'node:util'
import { version as cefVersion } from './lib/nativeCef.mjs'
import { download } from './lib/nativeDownload.mjs'
import { version as plctagVersion } from './lib/nativePlctag.mjs'

const root = fileURLToPath(new URL('..', import.meta.url))
const TITLE = 'Dependencies to update by hand'

/** The numbers of a release version. Anything else, such as a prerelease or an error page, is refused. */
function numbers(version) {
  if (!/^\d+(\.\d+)+$/.test(version)) throw Error(`Not a release version: ${version}`)
  return version.split('.').map(Number)
}

/** Above zero when `a` is newer than `b`. */
export function compareVersions(a, b) {
  const [x, y] = [numbers(a), numbers(b)]
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    const difference = (x[i] ?? 0) - (y[i] ?? 0)
    if (difference) return difference
  }
  return 0
}

/**
 * What to do with the issue. `findings` are `{ key, text }`, and `last` is the newest issue this script opened, or
 * undefined. The issue's text carries the keys. An issue that a person closed stays closed until the keys change, so
 * closing it is how to put an update off. A new key is said in a comment, because GitHub tells nobody of an edit.
 */
export function planIssue(findings, last) {
  const keys = findings.map(f => f.key).sort()
  const before = JSON.parse(/<!-- upstream (\[.*\]) -->/.exec(last?.body ?? '')?.[1] ?? '[]')
  const open = last?.state === 'OPEN'
  if (!keys.length) return open ? { action: 'close' } : { action: 'none' }
  if (JSON.stringify(keys) === JSON.stringify(before)) return { action: 'none' }
  const body = [
    'These are not covered by Dependabot. Close this issue to put them off: it comes back when something changes.',
    ...findings.map(f => '- ' + f.text),
    `<!-- upstream ${JSON.stringify(keys)} -->`,
  ].join('\n\n')
  const added = findings.filter(f => !before.includes(f.key))
  // Something was fixed and nothing is new: an open issue gets shorter, and a closed one stays closed.
  if (!added.length) return open ? { action: 'edit', body } : { action: 'none' }
  return open ? { action: 'edit', body, comment: added.map(f => '- New: ' + f.text).join('\n\n') } : { action: 'create', body }
}

const gh = args => execFileSync('gh', args, { cwd: root, encoding: 'utf8' })
const text = async url => (await download(url)).toString('utf8')
const json = async url => JSON.parse(await text(url))

async function outdated(pretend) {
  const [cefBuilds, cefIndex, usd] = await Promise.all([
    json('https://cef-builds.spotifycdn.com/index.json'),
    // One line of JSON for each version. The API of crates.io itself refuses Node's fetch.
    text('https://index.crates.io/3/c/cef'),
    json('https://registry.npmjs.org/@huggingface/usd-web-viewer/latest'),
  ])
  const cefStable = cefBuilds.windows64.versions.filter(v => v.channel === 'stable')
    .map(v => v.cef_version.split('+')[0])
    // Builds from before 2019 are named another way, like 3.3683.1920.g9f41a27.
    .filter(v => /^\d+\.\d+\.\d+$/.test(v)).sort(compareVersions).at(-1)
  const [crate, crateCef] = cefIndex.trim().split('\n').map(line => JSON.parse(line))
    .filter(v => !v.yanked && !v.vers.split('+')[0].includes('-')).map(v => v.vers.split('+'))
    .sort((a, b) => compareVersions(a[0], b[0])).at(-1)
  const libraries = [
    {
      name: 'libplctag', ours: plctagVersion,
      latest: gh(['api', 'repos/libplctag/libplctag/releases/latest', '--jq', '.tag_name']).trim().replace(/^v/, ''),
      how: '[Release notes](https://github.com/libplctag/libplctag/releases). Change the version and the hashes in `scripts/lib/nativePlctag.mjs`, and the version in `eip.rs` and `THIRD_PARTY_NOTICES.md`.',
    },
    {
      name: 'CEF', ours: cefVersion, latest: cefStable,
      how: `It carries Chromium's security fixes. The newest \`cef\` crate is ${crate}, for CEF ${crateCef}: the crate in \`apps/native/Cargo.toml\` and the hashes in \`scripts/lib/nativeCef.mjs\` change together.`,
    },
    {
      name: 'usd-reader', ours: JSON.parse(readFileSync(join(root, 'vendor/usd-reader/package.json'), 'utf8')).version,
      latest: usd.version, how: '`vendor/usd-reader/README.md` says how to update it.',
    },
  ]
  for (const name of Object.keys(pretend)) if (!libraries.some(l => l.name === name)) throw Error(`--pretend: no ${name}`)
  return libraries.flatMap(({ name, ours, latest, how }) => {
    const have = pretend[name] ?? ours
    const behind = compareVersions(latest, have) > 0
    console.log(`${behind ? 'BEHIND' : 'ok    '}  ${name} ${have}, latest ${latest}`)
    return behind ? [{ key: `${name} ${latest}`, text: `**${name}**: we have ${have}, the latest is ${latest}. ${how}` }] : []
  })
}

/** Only vulnerabilities become findings. A crate that is unmaintained or unsound is printed: most need no change here. */
async function vulnerable(cargoAudit) {
  const locks = execFileSync('git', ['ls-files', '*Cargo.lock'], { cwd: root, encoding: 'utf8' }).trim().split('\n')
  const audit = async (lock, ...flags) => {
    const args = ['audit', '--json', ...flags, '--file', lock]
    // It exits with 1 when it finds something, and prints the same report.
    const run = await promisify(execFile)(cargoAudit, args, { cwd: root, maxBuffer: 64 * 1024 * 1024 }).catch(e => e)
    if (!run.stdout?.startsWith('{')) throw Error(`cargo-audit failed on ${lock}: ${run.stderr || run.message}`)
    return { lock, report: JSON.parse(run.stdout) }
  }
  // The first run downloads the advisories, which the others read.
  const reports = [await audit(locks[0])]
  reports.push(...await Promise.all(locks.slice(1).map(lock => audit(lock, '--no-fetch'))))
  const found = new Map()
  const notes = new Set()
  for (const { lock, report } of reports) {
    for (const { advisory, versions, package: crate } of report.vulnerabilities.list) {
      const key = `${advisory.id} ${crate.name} ${crate.version}`
      const entry = found.get(key) ?? { advisory, versions, crate, locks: [] }
      entry.locks.push(lock)
      found.set(key, entry)
    }
    for (const [kind, list] of Object.entries(report.warnings)) {
      for (const w of list) notes.add(`${kind}: ${w.package.name} ${w.package.version} ${w.advisory?.id ?? ''}`)
    }
  }
  console.log(`${found.size ? 'FOUND ' : 'ok    '}  ${found.size} vulnerabilities in ${locks.length} Rust lockfiles`)
  for (const note of notes) console.log('note    ' + note)
  return [...found].map(([key, { advisory, versions, crate, locks }]) => ({
    key,
    // An @ in a title would notify whoever has that name.
    text: `**${crate.name} ${crate.version}**: ${advisory.title.replaceAll('@', '')} ([${advisory.id}](https://rustsec.org/advisories/${advisory.id})). Fixed in: ${versions.patched.join(', ') || 'no release yet'}. In ${locks.map(l => `\`${l}\``).join(', ')}.`,
  }))
}

function updateIssue(findings, login) {
  // By author too, so nobody else's issue with this title is edited.
  const [last] = JSON.parse(gh(['issue', 'list', '--state', 'all', '--author', 'app/github-actions', '--search', `"${TITLE}" in:title sort:created-desc`,
    '--limit', '1', '--json', 'number,state,body']))
  const { action, body, comment } = planIssue(findings, last)
  const number = String(last?.number)
  if (action === 'create') gh(['issue', 'create', '--title', TITLE, '--body', body, '--assignee', login, '--label', 'dependencies'])
  if (action === 'edit') gh(['issue', 'edit', number, '--body', body])
  if (comment) gh(['issue', 'comment', number, '--body', comment])
  if (action === 'close') gh(['issue', 'close', number, '--comment', 'Everything here is up to date.'])
  console.log(`issue: ${action}`)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: {
    'cargo-audit': { type: 'string' }, issue: { type: 'string' }, pretend: { type: 'string', multiple: true, default: [] },
  } })
  const findings = await outdated(Object.fromEntries(values.pretend.map(p => p.split('='))))
  if (values['cargo-audit']) findings.push(...await vulnerable(resolve(values['cargo-audit'])))
  for (const { text } of findings) console.log('\n' + text)
  if (values.issue) updateIssue(findings, values.issue)
}
