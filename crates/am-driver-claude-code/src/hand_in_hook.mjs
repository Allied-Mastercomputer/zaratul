// The Claude Code hook of a run's hand-in: PostToolUse on the file tools checks a written owed file, Stop sends back a
// run that still owes one. The ledger is am_backend_proto's (hand_in.mjs, written beside this file); each hook call is
// its own process, so the ledger's state is kept in a file between calls. Exit 2 with the message on stderr is how a
// Claude Code hook hands a message to the model.
// Usage: node hand_in_hook.mjs <hand-in.json> <state.json> post|stop   (the hook's JSON on stdin)
// Plain ESM, Node built-ins only.

import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { isAbsolute, normalize, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'

import { HandIn } from './hand_in.mjs'

/** The message one hook call hands to the model, or undefined. */
export function handle(kind, input, ledger, exists = existsSync) {
  if (kind === 'stop') return ledger.nudge(exists)
  const file = input?.tool_input?.file_path
  if (!file) return undefined
  const path = normalize(isAbsolute(file) ? file : resolve(input.cwd ?? '.', file))
  return ledger.written(path)
}

function main([specPath, statePath, kind]) {
  const spec = JSON.parse(readFileSync(specPath, 'utf8'))
  const saved = existsSync(statePath) ? JSON.parse(readFileSync(statePath, 'utf8')) : undefined
  const ledger = new HandIn(spec, undefined, saved)
  const input = JSON.parse(readFileSync(0, 'utf8') || '{}')
  const message = handle(kind, input, ledger)
  writeFileSync(statePath, JSON.stringify(ledger.saved()))
  if (message !== undefined) {
    process.stderr.write(message)
    process.exit(2)
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) main(process.argv.slice(2))
