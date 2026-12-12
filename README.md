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
| `am-backend-router` | Drivers by kind, instances from configuration, requests routed by alias, capability checks, fallback and per-instance concurrency limits. |
| `am-backend-process` | What subprocess backends share: finding the program, its environment, streaming its output under a timeout and a cancel flag. |
| `am-backend-session` | Conversations over the router: a session bound to an instance, model switches with a transition policy, history handoff and delegation. |
| `am-backend-testkit` | A scripted fake backend and model, and the conformance cases every driver and model client passes. |
| `am-agent-loop` | A domain-free agent loop: turns of model calls and tool calls over the host's tools, prompt, per-turn context and approvals; every request extends the one before it, so the provider's prompt cache keeps the prefix. |

## Configuration

A harness embeds one section in its own config file and passes it to the router:

```toml
[backends.claude]
driver = "claude-code"
max_concurrent = 2

[backends.dsh-deepseek]
driver = "dsh"
profile = "headless"
max_concurrent = 4

[backends.gemini]
driver = "acp"
command = ["gemini", "--experimental-acp"]

[models]
strong = { backend = "claude", model = "opus" }
main   = { backend = "claude", model = "sonnet" }
cheap  = { backend = "dsh-deepseek", model = "deepseek-official/deepseek-flash", fallback = [{ backend = "gemini", model = "gemini-flash" }] }
```

Loading validates the section: an unknown driver, an unknown instance or an alias with no route is an error.

## Use

The crates are taken by git tag:

```toml
[dependencies]
am-backend-router = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.6.0" }
am-driver-claude-code = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.6.0" }
```

```rust
let registry = Registry::new()
    .with(ClaudeCode::new())
    .with(Dsh::new())
    .with(Acp::new());
let config: Config = toml::from_str(section)?;          // the section the harness embeds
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

MIT OR Apache-2.0, at your option.