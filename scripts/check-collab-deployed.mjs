// Is the live collab server running the code in server/? Nothing deploys it but a person (server/deploy.sh), so the
// website's deploy runs this and warns when it is behind. It never fails: the website does not depend on the answer.
//
//   node scripts/check-collab-deployed.mjs [https://collab.example.org]
import { appendFileSync } from 'node:fs'
import { serverFingerprint } from '../server/fingerprint.mjs'

const base = (process.argv[2] ?? process.env.VITE_COLLAB_URL ?? 'https://collab.openindustryproject.org')
  .replace(/^ws/, 'http').replace(/\/+$/, '')
const expected = serverFingerprint()
const redeploy = 'To update it, run: bash server/deploy.sh'

let problem
try {
  const response = await fetch(base + '/healthz', { signal: AbortSignal.timeout(15000) })
  if (!response.ok) throw Error('HTTP ' + response.status)
  const { fingerprint } = await response.json()
  if (!fingerprint) problem = `The collab server runs code from before it reported a fingerprint. ${redeploy}`
  else if (!/^[0-9a-f]{16}$/.test(fingerprint)) problem = 'The collab server reported a fingerprint that is not one.'
  else if (fingerprint !== expected) problem = `The collab server does not run the code in server/ (it runs ${fingerprint}, the repository has ${expected}). ${redeploy}`
} catch (error) {
  problem = `Could not ask the collab server which code it runs: ${error.cause?.code ?? error.message}`
}

if (!problem) console.log('ok    the collab server runs the code in server/', expected)
else if (!process.env.GITHUB_ACTIONS) console.log('WARN ', problem)
else {
  console.log('::warning title=Collab server::' + problem)
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `\n> [!WARNING]\n> ${problem}\n`)
}
