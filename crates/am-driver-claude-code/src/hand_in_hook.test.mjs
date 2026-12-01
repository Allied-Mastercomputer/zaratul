// Tests of the Claude Code hand-in hook (hand_in_hook.mjs), beside the ledger it imports.
import assert from 'node:assert/strict'
import { test } from 'node:test'

import { HandIn } from './hand_in.mjs'
import { handle } from './hand_in_hook.mjs'

const text = { refused: 'refused {file}: {why}', nudge: 'owe:\n{owed}', missing: '- {file}: missing', refused_line: '- {file}: {why}', done: 'done' }
const spec = { files: ['/w/out/1.md'], check: ['tool', 'handin'], nudges: 1, text }

test('PostToolUse checks the written owed file, relative paths against the hook cwd', () => {
  const ledger = new HandIn(spec, () => ({ ok: false, output: 'no title line' }))
  assert.equal(handle('post', { tool_input: { file_path: '/w/notes.md' } }, ledger), undefined)
  assert.equal(handle('post', { cwd: '/w', tool_input: { file_path: 'out/1.md' } }, ledger), 'refused /w/out/1.md: no title line')
})

test('Stop sends back a run owing a file, once', () => {
  const ledger = new HandIn(spec, () => ({ ok: true, output: '' }))
  assert.equal(handle('stop', {}, ledger, () => false), 'owe:\n- /w/out/1.md: missing')
  assert.equal(handle('stop', {}, ledger, () => false), undefined)
})
