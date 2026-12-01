// Tests of the hand-in ledger (hand_in.mjs), the cases of am_backend_proto's HandInLedger tests. Run: `node --test crates/am-driver-dsh/src/hand_in.test.mjs`.
import assert from 'node:assert/strict'
import { test } from 'node:test'

import { HandIn } from './hand_in.mjs'

const text = {
  refused: 'Hand-in check refused {file}:\n{why}\nFix these problems and write the whole file again.',
  nudge: 'You are not done.\n{owed}\nWrite each file now.',
  missing: '- {file}: not written yet',
  refused_line: '- {file}: refused by the check:\n{why}',
  done: 'done',
}
const spec = { files: ['/r/out/1.md', '/r/out/tx.json'], check: ['tool', 'handin'], nudges: 1, text }
const checker = verdicts => argv => verdicts[argv.at(-1)] ?? { ok: true, output: '' }

test('a written file is checked; a refusal comes back as feedback', () => {
  const h = new HandIn(spec, checker({ '/r/out/tx.json': { ok: false, output: 'tx.chapter: must be 26' } }))
  assert.equal(h.written('/r/notes.md'), undefined, 'a file the run does not owe is not checked')
  assert.equal(h.written('/r/out/1.md'), undefined)
  assert.match(h.written('/r/out/tx.json'), /refused \/r\/out\/tx.json:\ntx.chapter: must be 26/)
  assert.equal(h.complete(), false)
})

test('a run stopping while it owes a file is sent back, as often as its nudges allow', () => {
  const h = new HandIn(spec, checker({}))
  h.written('/r/out/1.md')
  const msg = h.nudge(() => false)
  assert.match(msg, /\/r\/out\/tx.json: not written yet/)
  assert.doesNotMatch(msg, /1\.md/)
  assert.equal(h.nudge(() => false), undefined, 'no nudges left')
})

test('an owed file already on disk is checked at the end; all accepted means done', () => {
  const h = new HandIn(spec, checker({}))
  h.written('/r/out/1.md')
  assert.equal(h.nudge(() => true), undefined)
  assert.equal(h.complete(), true)
  const open = new HandIn({ files: ['/a'], check: null, nudges: 2, text })
  assert.equal(open.written('/a'), undefined, 'no check: a written file is accepted')
  assert.equal(open.complete(), true)
})

test('the state a hook process saves restores the ledger', () => {
  const h = new HandIn(spec, checker({ '/r/out/tx.json': { ok: false, output: 'bad' } }))
  h.written('/r/out/1.md')
  h.written('/r/out/tx.json')
  const again = new HandIn(spec, checker({}), JSON.parse(JSON.stringify(h.saved())))
  assert.equal(again.verdicts.get('/r/out/1.md'), undefined)
  assert.equal(again.verdicts.get('/r/out/tx.json'), 'bad')
  assert.equal(again.complete(), false)
})
