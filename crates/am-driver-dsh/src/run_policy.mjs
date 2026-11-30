// Run policy for `dsh headless` (written beside each run's overlay by the dsh driver; its Rust module docs explain
// the whole). DSH has no per-path permission rules, no command allow-list and no turn cap, so this plugin enforces the
// run's policy on tools/pre-execute, as `claude -p --allowedTools … --max-turns` does:
// - reads only under the granted trees (or the run's own working folder), never what a deny names;
// - writes only to the granted files and trees;
// - shell: one command starting with a granted prefix, nothing chained or redirected;
// - the web tools only when granted; every other tool is refused;
// - after `maxTurns` model steps every tool is refused, so the agent hands in what it has.
// Plain ESM, Node built-ins only.

import { readFileSync } from 'node:fs'
import { isAbsolute, normalize, resolve, sep } from 'node:path'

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

/** Why the call is refused, or undefined when it may run. Past the turn cap only writes the grants allow may run,
 *  so the agent can still hand in its output files. */
export function refusal(policy, tool, args, turns) {
  const why = ruleRefusal(policy, tool, args)
  if (why !== undefined) return why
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

export function apply(ctx, config) {
  const policy = load(config.policy)
  let turns = 0
  ctx.on('session/event', (_session, event) => {
    if (event?.type === 'step/start') turns += 1
  })
  ctx.on('tools/pre-execute', async (exec, next) => {
    const why = refusal(policy, exec.name, exec.arguments, turns)
    return why === undefined ? next() : { kind: 'deny', reason: `Run policy: ${why}.` }
  })
}
