// Run policy for `dsh headless` (written beside each run's overlay by the dsh driver; its Rust module docs explain
// the whole). DSH has no per-path permission rules, no command allow-list and no turn cap, so this plugin enforces the
// run's policy on tools/pre-execute, as `claude -p --allowedTools … --max-turns` does:
// - reads only under the granted trees (or the run's own working folder), never what a deny names;
// - writes only to the granted files and trees;
// - shell: one command starting with a granted prefix, nothing chained or redirected;
// - the web tools only when granted; every other tool is refused;
// - after `maxTurns` model steps every tool is refused, so the agent hands in what it has;
// - each model request DSH retries (its llm/retry session event, which `--json` leaves out) is written to stdout as
//   a `{"type":"retry"}` line beside the JSON stream, so the run's owner sees a stalled provider while it waits;
// - a hand-in (`handIn`, the ledger in hand_in.mjs): each owed file is checked as it is written and a refusal comes
//   back to the model in the same run (`tools/post-execute`); a run stopping while it owes a file is sent back
//   (`agent/turn-stopping`); once every owed file is accepted only rewriting them is allowed, so the run ends.
// Plain ESM, Node built-ins only.

import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { isAbsolute, normalize, resolve, sep } from 'node:path'

import { HandIn } from './hand_in.mjs'

export const name = 'run-policy'

const SHELL_META = /[;&|`<>\n]|\$\(/

export function load(file) {
  return JSON.parse(readFileSync(file, 'utf8'))
}

function abs(p, cwd) {
  return normalize(isAbsolute(p) ? p : resolve(cwd, p))
}

function under(p, root) {
  return p === root || p.startsWith(root.endsWith(sep) ? root : root + sep)
}

function globMatch(p, glob) {
  const re = new RegExp('^' + glob.split('*').map(s => s.replace(/[.+?^${}()|[\]\\]/g, '\\$&')).join('.*') + '$')
  return re.test(p)
}

function mayRead(policy, p) {
  if (policy.denyTrees.some(t => under(p, t)) || policy.denyGlobs.some(g => globMatch(p, g))) return false
  return under(p, policy.cwd) || policy.readTrees.some(t => under(p, t))
}

function mayWrite(policy, p) {
  return policy.editFiles.includes(p) || policy.editTrees.some(t => under(p, t))
}

function patchPaths(text) {
  return [...String(text ?? '').matchAll(/^\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)$/gm)].map(m => m[1].trim())
}

/** Whether the call writes files (the only calls allowed past the turn cap: handing in). */
function writes(tool, args) {
  return ['write', 'edit', 'apply_patch'].includes(tool) || (tool === 'str_replace_editor' && args?.command !== 'view')
}

/** The absolute paths a writing call writes. */
export function writtenPaths(tool, args, cwd) {
  const a = args ?? {}
  const paths = tool === 'apply_patch' ? patchPaths(a.input) : [a.file_path ?? a.path]
  return paths.filter(x => x !== undefined && x !== null).map(x => abs(String(x), cwd))
}

/** Why the call is refused, or undefined when it may run. Past the turn cap only writes the grants allow may run,
 *  so the agent can still hand in its output files; once its hand-in is complete (`done`) only rewriting an owed
 *  file may run. */
export function refusal(policy, tool, args, turns, done = false) {
  const why = ruleRefusal(policy, tool, args)
  if (why !== undefined) return why
  if (done) {
    const owed = new Set(policy.handIn?.files ?? [])
    const rewrite = writes(tool, args) && writtenPaths(tool, args, policy.cwd).every(p => owed.has(p))
    if (!rewrite) return policy.handIn?.text?.done ?? 'your files are handed in: end the run now'
  }
  if (policy.maxTurns && turns > policy.maxTurns && !writes(tool, args)) {
    return 'turn cap reached: only writing your output files is allowed now; hand in what you have'
  }
  return undefined
}

/** Why the policy's grants and denials refuse the call, or undefined. */
function ruleRefusal(policy, tool, args) {
  const a = args ?? {}
  const has = t => policy.tools.includes(t)
  const p = x => abs(String(x ?? ''), policy.cwd)
  const read = (path) => (has('Read') && mayRead(policy, p(path)) ? undefined : `may not read ${p(path)}`)
  const write = (path) => ((has('Write') || has('Edit')) && mayWrite(policy, p(path)) ? undefined : `may not write ${p(path)}`)
  switch (tool) {
    case 'read':
    case 'read_image':
      return read(a.file_path)
    case 'write':
    case 'edit':
      return write(a.file_path)
    case 'str_replace_editor':
      return a.command === 'view' ? read(a.path) : write(a.path)
    case 'apply_patch': {
      const paths = patchPaths(a.input)
      if (paths.length === 0) return 'empty patch'
      for (const x of paths) {
        const why = write(x)
        if (why) return why
      }
      return undefined
    }
    case 'grep':
    case 'glob': {
      if (!has(tool === 'grep' ? 'Grep' : 'Glob')) return `${tool} is not allowed in this run`
      return mayRead(policy, p(a.path ?? policy.cwd)) ? undefined : `may not search ${p(a.path ?? policy.cwd)}`
    }
    case 'bash': {
      if (!has('Bash')) return 'no shell in this run'
      const cmd = String(a.command ?? '').trim()
      if (SHELL_META.test(cmd)) return 'one command only: no chaining, pipes or redirection'
      const ok = policy.commands.some(c => cmd === c || cmd.startsWith(c + ' '))
      return ok ? undefined : `only these commands may run: ${policy.commands.join(', ')}`
    }
    case 'web_search':
      return has('WebSearch') ? undefined : 'no web in this run'
    case 'web_fetch':
      return has('WebFetch') ? undefined : 'no web in this run'
    default:
      return `${tool} is not allowed in this run`
  }
}

/** The `retry` stream line of DSH's llm/retry session event data. */
export function retryLine(data) {
  const f = data?.failure ?? {}
  const why = [f.status, f.code, f.message].filter(x => x !== undefined && x !== null && x !== '').join(' ')
  return JSON.stringify({
    type: 'retry',
    attempt: data?.retry ?? 1,
    of: data?.maxRetries ?? null,
    delayMs: Math.max(0, Math.round(data?.delayMs ?? 0)),
    why,
  })
}

/** A harness message for the next step (the shape of dsh-llm's createUserMessage). */
function userMessage(text) {
  return Object.freeze({ id: randomUUID(), role: 'user', content: [{ type: 'text', text }], source: { kind: 'user' } })
}

export function apply(ctx, config) {
  const policy = load(config.policy)
  const handIn = policy.handIn ? new HandIn(policy.handIn) : null
  let turns = 0
  ctx.on('session/event', (_session, event) => {
    if (event?.type === 'step/start') turns += 1
    if (event?.type === 'llm/retry') process.stdout.write(retryLine(event.data) + '\n')
  })
  ctx.on('tools/pre-execute', async (exec, next) => {
    const why = refusal(policy, exec.name, exec.arguments, turns, handIn?.complete() ?? false)
    return why === undefined ? next() : { kind: 'deny', reason: `Run policy: ${why}.` }
  })
  if (!handIn) return
  ctx.on('tools/post-execute', async (exec, result, next) => {
    const decision = await next()
    if (result?.isError || !writes(exec.name, exec.arguments)) return decision
    for (const path of writtenPaths(exec.name, exec.arguments, policy.cwd)) {
      const feedback = handIn.written(path)
      if (feedback !== undefined) return { kind: 'block', feedback: [{ type: 'text', text: feedback }] }
    }
    return decision
  })
  ctx.on('agent/turn-stopping', ({ agent }) => {
    const message = handIn.nudge(existsSync)
    if (message !== undefined) agent.steer(userMessage(message))
  })
}
