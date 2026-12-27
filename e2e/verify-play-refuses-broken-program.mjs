// Play with a program that does not compile, through the real editor (controller/simRun.ts beginRun).
//
// A run of the parts with no program looks like a run of the program: belts that the program would drive sit in hand
// control, and only the PLC panel says why. So Play stops before the world's first step, says why in a notice, and
// the PLC panel keeps the error. A program that compiles still runs, and an empty program still runs the parts.
// Run: node e2e/verify-play-refuses-broken-program.mjs

/* global process, console, window, localStorage */
import { chromium } from 'playwright'
import { startServer } from './_server.mjs'

const BELT = [{ id: 'belt', type: 'part', packageId: 'oip.belt-conveyor', position: [0, 0.8, 0], rotationY: 0, params: { shapePreset: 'custom', segments: [[3, 0]], width: 0.8, standHeight: 0.8, speed: 0.5, runTag: 'Run' } }]
const BROKEN = 'PROGRAM Main\nVAR Run : BOOL; END_VAR\nRun := TRUE\nRun := ;\nEND_PROGRAM\n'
const GOOD = 'PROGRAM Main\nVAR Run : BOOL; END_VAR\nRun := TRUE;\nEND_PROGRAM\n'

let failures = 0
function expect(ok, what) {
  if (ok) console.log('  ok:', what)
  else {
    failures++
    console.error('  FAIL:', what)
  }
}

const { url, vite } = await startServer()
const browser = await chromium.launch()
try {
  const page = await browser.newPage({ viewport: { width: 1400, height: 900 } })
  await page.addInitScript(() => {
    localStorage.setItem('oip-web/tutorial-done', '1')
  })
  const pageErrors = []
  page.on('pageerror', (e) => pageErrors.push(e.message))
  await page.goto(url)
  await page.waitForFunction(() => !!window.__oip?.store && !!window.__oip?.controller, null, { timeout: 60000, polling: 250 })
  await page.evaluate((parts) => {
    const s = window.__oip.store
    s.loadScene({ ...s.getState().scene, parts })
  }, BELT)
  const play = async (src) => {
    await page.evaluate((text) => {
      window.__oip.controller.stop()
      window.__oip.store.dismissSaveNotice()
      window.__oip.store.setStProgram(text)
    }, src)
    await page.evaluate(() => window.__oip.controller.run())
    await page.waitForTimeout(2500) // the compiler download, then the attach
    return page.evaluate(() => ({
      running: window.__oip.store.getState().running,
      status: window.__oip.controller.programStatus,
      notice: window.__oip.store.getState().saveNotice,
    }))
  }

  console.log('--- a program that does not compile ---')
  const broken = await play(BROKEN)
  expect(!broken.running, 'Play stops instead of running the parts without the program')
  expect(!broken.status.attached && !!broken.status.error, `the PLC panel keeps the error (${broken.status.error})`)
  expect(!!broken.notice && broken.notice.message === broken.status.error, `a notice gives the same reason (${broken.notice?.title}: ${broken.notice?.message})`)

  console.log('--- the same program fixed ---')
  const good = await play(GOOD)
  expect(good.running && good.status.attached && !good.status.error, `Play runs it (${JSON.stringify({ running: good.running, error: good.status.error })})`)

  console.log('--- no program at all ---')
  const empty = await play('')
  expect(empty.running && !empty.status.error, 'Play runs the parts by hand, as before')

  await page.evaluate(() => window.__oip.controller.stop())
  expect(pageErrors.length === 0, `no page errors (${pageErrors.join('; ')})`)
} catch (err) {
  failures++
  console.error('  FAIL:', err)
} finally {
  await browser.close()
  await vite.kill()
}
if (failures) {
  console.error(`\n${failures} assertion(s) failed`)
  process.exit(1)
}
console.log('\nall ok')
