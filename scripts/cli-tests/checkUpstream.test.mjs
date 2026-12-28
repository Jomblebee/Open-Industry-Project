import { expect, it } from 'vitest'
import { compareVersions, planIssue } from '../check-upstream.mjs'

// A mistake here is silent: no issue appears, and that reads as "up to date".
const plctag = { key: 'libplctag 2.7.4', text: 'libplctag is behind' }
const cef = { key: 'CEF 158.0.10', text: 'CEF is behind' }
const issue = (findings, state = 'OPEN') => ({ state, body: planIssue(findings).body })

it('orders versions by number and refuses what is not a release', () => {
  expect(compareVersions('158.0.10', '158.0.9')).toBeGreaterThan(0)
  expect(compareVersions('2.7', '2.7.0')).toBe(0)
  expect(compareVersions('2.7.4', '2.10.0')).toBeLessThan(0)
  expect(() => compareVersions('2.8.0-rc1', '2.7.4')).toThrow('Not a release version')
})

it('opens an issue, says what is new, and closes it when nothing is behind', () => {
  expect(planIssue([])).toEqual({ action: 'none' })
  expect(planIssue([plctag])).toMatchObject({ action: 'create', body: expect.stringContaining(plctag.text) })
  expect(planIssue([plctag], issue([plctag]))).toEqual({ action: 'none' })
  const more = planIssue([plctag, cef], issue([plctag]))
  expect(more).toMatchObject({ action: 'edit', comment: '- New: CEF is behind' })
  expect(planIssue([cef, plctag], { state: 'OPEN', body: more.body })).toEqual({ action: 'none' })
  const fewer = planIssue([cef], issue([plctag, cef]))
  expect(fewer.action).toBe('edit')
  expect(fewer.comment).toBeUndefined()
  expect(planIssue([], issue([plctag]))).toEqual({ action: 'close' })
})

it('leaves an issue that a person closed alone until there is something new', () => {
  expect(planIssue([plctag], issue([plctag], 'CLOSED'))).toEqual({ action: 'none' })
  expect(planIssue([plctag], issue([plctag, cef], 'CLOSED'))).toEqual({ action: 'none' })
  expect(planIssue([plctag, cef], issue([plctag], 'CLOSED')).action).toBe('create')
})
