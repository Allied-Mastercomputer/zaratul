// The hand-in ledger for drivers whose agent loop runs in another program (a harness plugin, a hook process): the
// same state and texts as this crate's HandInLedger (the texts come with the policy, rendered by the driver), over an
// injected check runner so the tests drive it without a harness. Shipped as `am_backend_proto::HAND_IN_JS`.
// Plain ESM, Node built-ins only.

import { spawnSync } from 'node:child_process'

/** Run a check command line: `{ ok, output }`. */
export function spawnCheck(argv) {
  const r = spawnSync(argv[0], argv.slice(1), { encoding: 'utf8', timeout: 120_000 })
  const output = `${r.stdout ?? ''}${r.stderr ?? ''}`.trim() || (r.error ? String(r.error.message) : '')
  return { ok: r.status === 0, output }
}

const fill = (template, file, why) => template.replaceAll('{file}', file).replaceAll('{why}', why)

export class HandIn {
  /**
   * @param spec - `{ files, check, nudges, text }` as the policy file carries it.
   * @param runCheck - `(argv) => { ok, output }`.
   */
  constructor(spec, runCheck = spawnCheck, saved = undefined) {
    this.files = [...(spec.files ?? [])]
    this.check = spec.check ?? null
    this.nudgesLeft = saved?.nudgesLeft ?? spec.nudges ?? 0
    this.text = spec.text
    this.runCheck = runCheck
    /** file -> undefined (accepted) or the refusal */
    this.verdicts = new Map((saved?.verdicts ?? []).map(([f, r]) => [f, r ?? undefined]))
  }

  /** The state a ledger living across processes (a hook per call) saves between calls. */
  saved() {
    return { nudgesLeft: this.nudgesLeft, verdicts: [...this.verdicts].map(([f, r]) => [f, r ?? null]) }
  }

  owes(path) {
    return this.files.includes(path)
  }

  /** Every owed file is written in this run and accepted. */
  complete() {
    return this.files.every(f => this.verdicts.has(f) && this.verdicts.get(f) === undefined)
  }

  judge(path) {
    let refusal
    if (this.check) {
      const { ok, output } = this.runCheck([...this.check, path])
      refusal = ok ? undefined : output || 'the check refused the file'
    }
    this.verdicts.set(path, refusal)
    return refusal
  }

  /** After the model wrote `path`: the feedback it gets, or undefined (accepted, or not an owed file). */
  written(path) {
    if (!this.owes(path)) return undefined
    const refusal = this.judge(path)
    return refusal === undefined ? undefined : fill(this.text.refused, path, refusal)
  }

  /** At the end of the run: the message sending it back while it owes a file and has nudges left. */
  nudge(exists) {
    const owed = []
    for (const f of this.files) {
      if (!this.verdicts.has(f)) {
        if (!exists(f)) {
          owed.push(fill(this.text.missing, f, ''))
          continue
        }
        this.judge(f)
      }
      const refusal = this.verdicts.get(f)
      if (refusal !== undefined) owed.push(fill(this.text.refused_line, f, refusal))
    }
    if (owed.length === 0 || this.nudgesLeft <= 0) return undefined
    this.nudgesLeft -= 1
    return this.text.nudge.replace('{owed}', owed.join('\n'))
  }
}
