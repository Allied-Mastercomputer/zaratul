<p align="center">
  <img src="docs/assets/readme/logo.svg" alt="zaratul" width="480">
</p>

# zaratul

Runs an agent harness's model work across several backends at once, with each request routed by alias and the
harness's policy enforced or refused.

zaratul is part of [Allied Mastercomputer](https://github.com/Allied-Mastercomputer). A harness hands it a request (a
prompt, a model alias, a policy, a working folder) and gets back one stream of events and one typed report. Which
program or provider runs the request comes from configuration. zaratul has no domain knowledge: a harness embeds its
config section, builds requests and reads events.

## What it gives a harness

- **Several backends live at once.** A strong alias can run on one program and a cheap alias on another, in the same
  run and in parallel.
- **One request shape, one event vocabulary.** The harness code does not change when the program behind an alias does.
- **A policy that is enforced or refused.** Tools, path grants and denials, allowed commands, a turn cap and the files a
  run owes (hand-in) are mapped onto each program. A request the program cannot honour is refused with the reason; it
  never runs looser than asked.
- **Health before work.** Each instance reports whether it is installed, authenticated and which version, before
  anything runs.
- **No async runtime required.** Calls block, and runs use std threads and channels; the API driver keeps its async
  HTTP client inside.

## Drivers

| Crate | Backend |
|---|---|
| `am-driver-claude-code` | Claude Code: a run is one non-interactive `claude -p`, with the policy rendered as its flags and settings. |
| `am-driver-dsh` | DSH (DeepSeek Harness): a run is one headless `dsh`, with the policy enforced by a generated plugin. |
| `am-driver-acp` | Any [Agent Client Protocol](https://agentclientprotocol.com) agent over stdio, with permission requests answered from the policy. |
| `am-driver-api` | A model over an HTTP API (OpenAI-compatible or Anthropic): one call at a time behind `ModelCall`, with retries, a cancel, a prompt-cache key and opt-in `cache_control`. |

Adding a backend means adding a driver crate and registering it; no code matches on backend names.

## Crates

| Crate | Purpose |
|---|---|
| `am-backend-proto` | The types and ports a harness and a backend share: requests, policy, events, reports, capabilities, health. No I/O. |
| `am-routing` | The routing section host harnesses share: runners and the models they offer, profiles, layers, profile selection, load checks, explain, and the router configuration it yields. |
| `am-handout` | A model step a host harness hands to the session that called it, and takes back: the shared contract (one JSON shape), how the session runs it, the check that its files were written, the one pending hand-out and the guard's question. |
| `am-backend-router` | Drivers by kind, instances from configuration, requests routed by alias, capability checks, fallback and per-instance concurrency limits. |
| `am-backend-process` | What subprocess backends share: finding the program, its environment, streaming its output under a timeout and a cancel flag. |
| `am-backend-session` | Conversations over the router: a session bound to an instance, model switches with a transition policy, history handoff and delegation. |
| `am-agent-claude-code` | A chat whose turns the Claude Code program runs on the person's own login, under the host's prompt, tools, approvals and history: a `TurnRunner` beside the API loop, going on from the program's session or from a handoff. |
| `am-backend-testkit` | A scripted fake backend and model, and the conformance cases every driver and model client passes. |
| `am-agent-loop` | A domain-free agent loop: turns of model calls and tool calls over the host's tools, prompt, per-turn context and approvals; every request extends the one before it, so the provider's prompt cache keeps the prefix. |

## Configuration

A harness embeds one routing section, read from each of its layers (built-in defaults, the user's file, the
project's, a member's, the environment) and passed to `am-routing`:

```toml
[runners.claude]               # another harness's CLI; its built-in models: strong=opus, main=sonnet, cheap=haiku
kind = "claude-code"

[runners.dsh-deepseek]
kind = "dsh"
profile = "headless"
max_concurrent = 4
models = { main = "deepseek-official/deepseek-chat", cheap = "deepseek-official/deepseek-flash" }

[runners.provider-x]           # a direct key: only the variable's name, never the key
kind = "api"
protocol = "openai"
key_env = "PROVIDER_X_KEY"
offers = ["x-reasoner", "x-chat", "x-flash"]
models = { main = "x-chat", agent = "x-chat" }

[runners.session]              # the session that called the harness over MCP
kind = "host"
host = "claude-code"
dispatch = "subagent"          # or "inline": the session writes the step itself

[profiles.default]
strong = "claude"
main = "dsh-deepseek"
cheap = { runner = "dsh-deepseek", fallback = ["claude"] }
agent = { runner = "provider-x", effort = "high" }   # the in-app chat, thinking hard

[profiles.plugin]
strong = "session"
main = "session"
cheap = "session"

[routing]
profile = "default"
hosts = { claude-code = "plugin" }
```

- A **runner** is where a step runs; `offers` lists every model it can run (the values of `models` when absent) and
  `models` is each alias's model there. A route may only name a model its runner offers.
- Each driver describes its settings (`Driver::info`): what each one does, what it takes and whether an instance needs
  it, for the harness's settings form. The settings that start a program, decide where a key is sent or loosen a rule are
  marked; `gated_keys` lists them, and a harness skips them in the files of a project nobody trusted.
- A **profile** routes each alias to a runner, with an optional model, thinking `effort` (`low`, `medium`, `high`) and
  fallbacks. A runner that takes no effort still runs, and the explain view says so. One profile runs:
  `--profile` or `--runner` (every alias on one runner), then the harness's profile variable, then
  `routing.hosts.<caller>`, then `routing.profile`, then `default`.
- Layers merge runners key by key and profiles alias by alias.
- Every problem is collected and the whole profile is refused; the explain view says, for each alias, where it runs,
  on which model, and where each came from.
- A change is written back with `apply(text, &change)`: one runner, route or profile of one layer's file, the rest of the
  file as it was. The harness resolves the merged layers with the new text before it saves.
- Each harness picks `subagent` or `inline` for its host runner in its own defaults, and marks the steps that need a
  clean context (those never run `inline`).
- The router's older section (`[backends]` + `[models]`) is read as a layer with a hint per table.

## Use

The crates are taken by git tag:

```toml
[dependencies]
am-routing = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.10.3" }
am-backend-router = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.10.3" }
am-driver-claude-code = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.10.3" }
```

```rust
let registry = Registry::new()
    .with(ClaudeCode::new())
    .with(Dsh::new())
    .with(Acp::new());
let mut layers = Layers::new();
for (name, text) in harness_layers { layers.push(name, toml::from_str(text)?); } // defaults, user, project, …
let resolved = resolve(&layers, &choice, &steps, &registry, &env)?; // one profile, checked whole
let config = resolved.router_config();                  // the targets a driver runs
let router = Router::new(&registry, config, &Env::new())?; // validates the configuration
let plan = router.plan(request)?;                       // picks instance and model, checks the policy; starts nothing
let handle = router.start(plan);                        // the run goes on its own thread
for event in handle.events() { /* stream */ }
let report = handle.wait()?;                            // `handle.canceller()` stops it early
```

`router.status()` reports the health of every instance, for a doctor screen.

The full design (words, crates, policy and capabilities, concurrency, sessions, testing and architecture) is in
[docs/DESIGN.md](docs/DESIGN.md).

## Develop

Run `nix develop` for the toolchain and tools, or use any Rust stable with clippy and rustfmt. The gate is:

```sh
nix flake check
```

It runs rustfmt, clippy (pedantic, `-D warnings`), docs, tests, the ast-grep rules, taplo and cargo-deny, and checks
that no crate names an application. No real model is called in the gate: drivers are tested against recorded streams
and the scripted fake in `am-backend-testkit`.

## License
