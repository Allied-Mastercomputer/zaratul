// Tests of the dsh driver's run policy (run_policy.mjs). Run: `node --test crates/am-driver-dsh/src/run_policy.test.mjs`
// (the flake check `dsh-policy` does).
import assert from 'node:assert/strict'
import { test } from 'node:test'

import { refusal, retryLine, writtenPaths } from './run_policy.mjs'

const policy = {
  cwd: '/cache/run-cwd',
  tools: ['Read', 'Write', 'Edit', 'Bash'],
  readTrees: ['/r'],
  editFiles: ['/r/book/text/1.md'],
  editTrees: ['/r/book/notes'],
  commands: ['tool check'],
  denyTrees: ['/r/book/text'],
  denyGlobs: ['/r/.env*'],
  maxTurns: 3,
}

test('reads: granted trees and the working folder, never a denial', () => {
  assert.equal(refusal(policy, 'read', { file_path: '/r/book/outline/a.md' }, 1), undefined)
  assert.equal(refusal(policy, 'read', { file_path: 'notes.md' }, 1), undefined)
  assert.match(refusal(policy, 'read', { file_path: '/r/.env.local' }, 1), /may not read/)
  assert.match(refusal(policy, 'read', { file_path: '/r/book/text/1.md' }, 1), /may not read/)
  assert.match(refusal(policy, 'read', { file_path: '/etc/passwd' }, 1), /may not read/)
  assert.match(refusal(policy, 'read', { file_path: '/r/../etc/passwd' }, 1), /may not read/)
})

test('writes: granted files and trees only', () => {
  assert.equal(refusal(policy, 'write', { file_path: '/r/book/text/1.md' }, 1), undefined)
  assert.equal(refusal(policy, 'edit', { file_path: '/r/book/notes/people.md' }, 1), undefined)
  assert.match(refusal(policy, 'write', { file_path: '/r/book/text/2.md' }, 1), /may not write/)
  assert.equal(refusal(policy, 'str_replace_editor', { command: 'create', path: '/r/book/notes/x.md' }, 1), undefined)
  assert.match(refusal(policy, 'apply_patch', { input: '*** Begin Patch\n*** Add File: /r/x.md\n+a\n*** End Patch' }, 1), /may not write/)
})

test('shell: one granted command, nothing chained', () => {
  assert.equal(refusal(policy, 'bash', { command: 'tool check /r/book 1' }, 1), undefined)
  assert.match(refusal(policy, 'bash', { command: 'tool check /r/book 1; rm -rf /' }, 1), /one command only/)
  assert.match(refusal(policy, 'bash', { command: 'tool check x > /r/a' }, 1), /one command only/)
  assert.match(refusal(policy, 'bash', { command: 'tool checkout' }, 1), /only these commands/)
  assert.match(refusal(policy, 'bash', { command: 'cat /r/.env' }, 1), /only these commands/)
})

test('other tools, the web and the turn cap', () => {
  assert.match(refusal(policy, 'subagent', {}, 1), /not allowed/)
  assert.match(refusal(policy, 'web_search', { query: 'x' }, 1), /no web/)
  assert.match(refusal(policy, 'grep', { pattern: 'x', path: '/r' }, 1), /not allowed/)
  assert.match(refusal(policy, 'read', { file_path: '/r/a.md' }, 4), /turn cap/)
  assert.match(refusal(policy, 'bash', { command: 'tool check /r/book 1' }, 4), /turn cap/)
  assert.equal(refusal(policy, 'write', { file_path: '/r/book/text/1.md' }, 4), undefined)
  assert.equal(refusal(policy, 'str_replace_editor', { command: 'create', path: '/r/book/notes/x.md' }, 4), undefined)
  assert.match(refusal(policy, 'str_replace_editor', { command: 'view', path: '/r/book/notes/x.md' }, 4), /turn cap/)
  assert.match(refusal(policy, 'write', { file_path: '/r/book/text/2.md' }, 4), /may not write/)
  assert.equal(refusal({ ...policy, maxTurns: null }, 'read', { file_path: '/r/a.md' }, 99), undefined)
})
test('a finished hand-in allows only rewriting the owed files', () => {
  const h = { ...policy, handIn: { files: ['/r/book/text/1.md'], text: { done: 'handed in: end now' } } }
  assert.equal(refusal(h, 'write', { file_path: '/r/book/text/1.md' }, 1, true), undefined)
  assert.match(refusal(h, 'read', { file_path: '/r/a.md' }, 1, true), /handed in: end now/)
  assert.match(refusal(h, 'edit', { file_path: '/r/book/notes/people.md' }, 1, true), /handed in/)
  assert.equal(refusal(h, 'read', { file_path: '/r/a.md' }, 1, false), undefined)
})

test('the paths a writing call writes', () => {
  assert.deepEqual(writtenPaths('write', { file_path: 'a.md' }, '/w'), ['/w/a.md'])
  assert.deepEqual(writtenPaths('str_replace_editor', { command: 'create', path: '/r/x.md' }, '/w'), ['/r/x.md'])
  assert.deepEqual(writtenPaths('apply_patch', { input: '*** Add File: /r/y.md\n+a' }, '/w'), ['/r/y.md'])
})

test('a DSH retry as its stream line', () => {
  const data = { retry: 2, maxRetries: 5, delayMs: 4100.6, failure: { status: 429, code: 'RATE_LIMIT', message: 'slow down' } }
  assert.deepEqual(JSON.parse(retryLine(data)), { type: 'retry', attempt: 2, of: 5, delayMs: 4101, why: '429 RATE_LIMIT slow down' })
  const always = { retry: 9, delayMs: 60000, failure: { code: 'TRANSPORT', message: '' } }
  assert.deepEqual(JSON.parse(retryLine(always)), { type: 'retry', attempt: 9, of: null, delayMs: 60000, why: 'TRANSPORT' })
})
