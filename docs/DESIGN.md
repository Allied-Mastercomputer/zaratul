# zaratul: design

zaratul runs model work for an agent harness across several backends at once. A harness hands it a request (a
prompt, a model alias, a policy, a working folder) and gets back one stream of events and a typed report; which
program or provider runs the request comes from configuration. Any harness, whatever its domain, plugs in the same
way: it embeds zaratul's config section, builds requests, reads events.

Status: plan. Nothing here is built yet; each milestone below is gated before the next starts.

## 1. Goals and non-goals

Goals:
- Several backends live at once, each request routed by alias: a strong alias on one program, a cheap alias on
  another, in the same run, in parallel.
- One request shape and one event vocabulary, whatever runs behind them.
- A policy the harness sets per request (tools, path grants and denials, allowed commands, turn cap) is enforced by
  the backend or the request is refused with the reason. Never run looser than asked.
- Adding a backend is adding a driver crate and registering it; no `match` on names anywhere.
- Usable with no async runtime: blocking calls, std threads and channels.
- Health per instance (installed, authenticated, version) before anything runs.

Non-goals:
- No domain knowledge: no prompts, roles, books, repos or app commands. The harness maps its roles to aliases and
  builds the policy.
- No automatic cost or quality router: routing is explicit configuration. Fallback exists only to a healthy instance
  that meets the same policy.
- No UI. A frontend reaches sessions through the harness, never through zaratul.
- No event store: history that must survive a provider switch is handed in by the harness (§7).

## 2. Words

| Word | Meaning |
|---|---|
| driver | code that knows one kind of program or provider (`claude-code`, `dsh`, `acp`, later `http`) |
| instance | one configured use of a driver with its own id and settings (`dsh-deepseek`, `dsh-openrouter`); several per driver |
| alias | a name the harness uses for a model choice (`strong`, `main`, `cheap`); a profile maps it to a runner + model |
| runner | where a model step runs: an instance of a driver kind, or `host`, the session that called the harness over MCP |
| offers | every model id a runner can run; a route may only name one of them |
| profile | each alias's runner, model and fallbacks; one profile per run |
| dispatch | how a `host` runner runs a step: `subagent` (a new subagent on the alias's model) or `inline` (the calling session itself) |
| request | one unit of work: prompt, alias, policy, folders, timeout, optional resume |
| run | a request being executed by one instance; streams events, ends with a report |
| session | several runs that share a conversation (multi-turn chat); milestone Z6 |
| policy | what a run may do: tools, path grants/denials, commands, turn cap |
| capabilities | what an instance can enforce or report; checked against the policy before a run starts |

## 3. Crates

All crates are `am-*` like the other shared families, MIT OR Apache-2.0, no application named (the gate's `names` check).

| Crate | Holds | Depends on |
|---|---|---|
| `am-backend-proto` | types only: `Request`, `Policy`, `Tool`, `Grant`, `Deny`, `Event`, `Usage`, `Report`, `Exit`, `Capabilities`, `Need`, `Health`, `InstanceId`, `Alias`, errors; the `Driver` and `Instance` traits | serde, thiserror |
| `am-routing` | the routing section: layers, profile selection, load checks against the harness's step table, explain, and the `Config` it yields for the router | proto, router |
| `am-backend-router` | `Registry` (drivers by kind), `Config` (serde section the harness embeds), `Router` (instances opened lazily, route alias → instance + model, capability check, fallback, per-instance concurrency limit), `Handle` for a started run (events, cancel, wait) | proto |
| `am-backend-process` | plumbing shared by subprocess drivers: find the executable, a minimal child environment, scratch folders per run, line-stream parsing with a `StreamParser` trait, timeout and kill | proto |
| `am-driver-claude-code` | `claude -p --output-format stream-json`: flags and settings from the policy, stream parser, report | proto, process |
| `am-driver-dsh` | `dsh headless --json`: profile, per-run overlay with provider/model and a policy plugin, stream parser | proto, process |
| `am-driver-acp` | any Agent Client Protocol agent over stdio (Gemini CLI, Goose, OpenCode, Kiro, Claude Code and Codex through their ACP adapters) | proto, process, agent-client-protocol |
| `am-backend-testkit` | `FakeDriver` (scripted events, failures, delays), the conformance suite every driver runs, recorded-stream fixtures | proto, router |
| `am-backend-session` (Z6) | multi-turn sessions over the router: bind, switch, handoff, delegate | proto, router |
| `am-agent-loop` | a session's turns: `TurnRunner` (what a host holds), `Agent` (the loop over a `ModelCall`), `Dispatch` (gate, approval and tool for every call) | proto |
| `am-agent-claude-code` | a `TurnRunner` whose turns the Claude Code program runs on the person's own login, with the host's prompt, tools and history | agent-loop, session (the handoff), driver-claude-code (its lines), process |
| `am-driver-http` (later) | a provider API driven by zaratul's own tool loop, tools enforcing the policy themselves | proto, an HTTP client |

## 4. API sketch

```rust
// am-backend-proto
pub trait Driver: Send + Sync {
    fn kind(&self) -> &'static str;                       // "claude-code", "dsh", "acp"
    fn create(&self, id: InstanceId, settings: &toml::Table, env: &Env) -> Result<Box<dyn Instance>, DriverError>;
}

pub trait Instance: Send + Sync {
    fn id(&self) -> &InstanceId;
    fn capabilities(&self) -> Capabilities;
    fn health(&self) -> Health;                           // installed, auth, version, detail; cached, refreshable
    fn models(&self) -> Result<Vec<ModelInfo>, DriverError>;  // empty when the program cannot list them
    fn start(&self, run: &Run<'_>, sink: EventSink) -> Result<RunControl, DriverError>;
}

pub struct Request {
    pub prompt: String,
    pub alias: Alias,
    pub policy: Policy,
    pub cwd: PathBuf,
    pub dirs: Vec<PathBuf>,                               // extra folders the run works in
    pub scratch: PathBuf,                                 // the run's own folder, chosen by the harness
    pub timeout: Option<Duration>,
    pub resume: Option<ResumeToken>,
    pub label: String,                                    // the harness's id for the run, carried into events and report
}

pub enum Event { Text(String), Thinking(String), ToolCall { name: String, input: Value },
                 ToolResult { error: bool, text: String }, Usage { call: Option<String>, model: Option<String>, usage: Usage },
                 Retry { attempt: u32, of: Option<u32>, delay_ms: u64, why: String } }   // a model request waits to be resent

pub struct Report {
    pub exit: Exit, pub turns: Option<u32>, pub usage: Usage, pub cost_usd: Option<f64>,
    pub model: Option<String>, pub resume: Option<ResumeToken>, pub stderr: String,
    pub raw: Option<Value>,                               // the program's own final record, kept verbatim for the harness's logs
}

// am-backend-router
let registry = Registry::new().with(ClaudeCode::driver()).with(Dsh::driver()).with(Acp::driver());
let router = Router::new(registry, config, env)?;     // validates: unknown driver, instance or alias is an error
let plan = router.plan(&request)?;                     // instance + model chosen, policy checked; nothing started
let handle = router.start(plan)?;                      // runs on its own thread
for event in handle.events() { /* stream */ }
let report = handle.wait()?;                           // or handle.cancel()
let health = router.health();                          // every instance, for a doctor screen
```

`Env` is what the harness injects (variables to pass, executable overrides, a `ProcessRunner` for tests); drivers read
no process environment of their own.

## 5. Configuration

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
agent = "provider-x"           # the in-app chat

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
- A **profile** routes each alias to a runner, with an optional model and fallbacks. One profile runs:
  `--profile` or `--runner` (every alias on one runner), then the harness's profile variable, then
  `routing.hosts.<caller>`, then `routing.profile`, then `default`.
- Layers merge runners key by key and profiles alias by alias.
- Every problem is collected and the whole profile is refused; the explain view says, for each alias, where it runs,
  on which model, and where each came from.
- Each harness picks `subagent` or `inline` for its host runner in its own defaults, and marks the steps that need a
  clean context (those never run `inline`).
- The router's older section (`[backends]` + `[models]`) is read as a layer with a hint per table.

`am-routing` turns the layers into a `Resolved` table: each alias's targets run on a driver, are handed out to the
calling session (`host`), or serve the in-app chat (an `api` runner through the model client, or a program the harness chats through). Its
`router_config()` is the `am_backend_router::Config` (`[backends]` + `[models]`) the router loads, so drivers keep
checking their own settings. A `host` runner is a route's only target: a handed-out step cannot fail over. What the
engine cannot verify for a `host` runner (which model ran, whether the context was clean) is shown as asked, not as
verified.

## 6. Policy and capabilities

- `Policy` = tools (closed enum), grants (`ReadTree`, `EditFile`, `EditTree`, `Command(prefix)`, `Use(tool)`), denials
  (`ReadTree`, `ReadGlob`), turn cap. Commands are plain prefixes the harness chooses.
- `Capabilities` = tool allow-list, path guard, turn cap, streaming, usage, cost, resume, MCP, cancel, list models.
- `plan()` calls `Capabilities::unmet(&policy)`; any unmet need refuses the request with the needs named. Fallback
  candidates are filtered the same way.
- Each driver maps the policy onto its program: Claude Code settings and permission rules; a DSH overlay and policy
  plugin; ACP permission requests answered by zaratul from the policy (deny by default).
- Hand-in (`Policy.hand_in`, `Capabilities.hand_in`): the files a run owes and a harness program checking each
  one (exit 0 accepts; its output is the refusal). One logic for every driver: `HandInLedger` (state) and
  `HandInText` (what the model reads), mirrored for out-of-process loops by `HAND_IN_JS` (same test cases). A file
  refused as it is written comes back to the model in the same run; a run stopping while it owes a file is sent back
  up to `nudges` times; a DSH run whose files are all accepted may only rewrite them. Adapters: DSH plugin
  (`tools/post-execute` block, `agent/turn-stopping` steer); Claude Code hooks (`PostToolUse`, `Stop`, exit 2;
  needs `node`); a native loop uses the ledger directly. Best effort: an instance without it still runs the request,
  and the harness checks the files after the run. Absorbed from ainovel-cli (`commit_chapter` with a stop guard,
  `llmcontract` correction in the same conversation) and InkOS (one result tool, schema refusal fed back).
- A DSH run that goes on past its turn cap by more than `STEPS_PAST_CAP` model steps is stopped and reads as capped
  (`error_max_turns`), as `claude -p --max-turns` does.

## 7. Concurrency, processes, sessions

- A run is one thread per started request; events go through a bounded channel to the harness.
- `max_concurrent` per instance: `start` blocks (or `try_start` returns busy) when the instance is full.
- Subprocess drivers: one child per run; timeout kills the process group; a child that dies mid-stream ends the run
  with `Exit::Crashed` and the partial events kept. The ACP driver keeps one agent process per instance and multiplexes
  sessions when the agent allows it; its async SDK runs on a small executor inside the driver's own thread.
- Sessions (Z6): a session binds instance + model; a switch follows a transition policy (reuse, switch model in place,
  restart and resume, new session with a token-budgeted transcript the harness supplies, refuse). A model-change notice
  is added to the history. `delegate` starts a child run on another alias from an allow-list in config.

## 8. Testing

- Unit: proto types, config validation, policy → flags/overlay rendering per driver (snapshots).
- Recorded streams: real `claude`/`dsh`/ACP outputs saved as fixtures; parsers must turn them into the expected
  events and report byte-for-byte.
- Conformance suite in `am-backend-testkit`: every driver passes the same cases (stream order, usage replace by call
  id, timeout, cancel, crash, refusal of an unmet policy) against a fake program.
- Router: two aliases on two fake instances in one run, concurrency limit, fallback filtered by capabilities, a down
  instance refused before start.
- No real model calls in the gate.

## 9. References

| Source | Taken | Not taken |
|---|---|---|
| T3 Code (TypeScript) | driver → instance registry, routing by instance id, capability flags instead of names, health/auth snapshot, session transition policy, transcript handoff, `delegate_task` | event-sourced server, Effect runtime |
| DSH | provider chosen per request, delegation behind an allow-list, model-change notice | its plugin system |
| agent-harness (Rust) | API shape: readiness, list models, registry, normalised run events | its run modes as the only policy |
| RustAgentAbstraction (Rust) | permission mapping per agent, one run per session at a time, auth status check | its custom reactor |
| agent-client-protocol (Rust) | used as the ACP driver's dependency | — |
| vibe-kanban executors, zag, ccc | how each CLI is called and parsed | tokio-only APIs |
| a host harness's current backend code | the policy model, capability refusal, the claude and dsh drivers and their stream parsers | its domain words, its env names |

Licences are checked per source before any code is copied, and credited in the file that holds it.

## 10. Milestones

- [x] Z0 Repo and gate: workspace, flake (`nix flake check`: fmt, clippy pedantic, doc, tests, snapshots, ast-grep,
  taplo, cargo-deny, names), licences, README, this design.
- [x] Z1 `am-backend-proto` and `am-backend-testkit` (fake driver, conformance suite skeleton).
- [x] Z2 `am-backend-router`: registry, config and validation, plan/start/wait/cancel, concurrency limit, fallback, health.
- [x] Z3 `am-backend-process` and `am-driver-claude-code` with recorded-stream fixtures.
- [x] Z4 `am-driver-dsh` with fixtures.
- [ ] Z5 First tag `v0.1.0`; a host harness moves onto it (its own plan), outputs unchanged.
- [x] Z6 `am-backend-session`: multi-turn, cancel, resume, switch and handoff, delegate.
- [x] Z7 `am-driver-acp`.
- [x] Z8 Hand-in (v0.2.0): `HandIn`, `HandInLedger`, `HandInText`, `HAND_IN_JS`; DSH and Claude Code adapters.
- [ ] Z9 `am-driver-api`: a pure API-key backend with zaratul's own agent loop on an LLM client library (rig or
  genai): provider calls, the file and shell tools under `Policy`, the hand-in through `HandInLedger` (a result tool
  with a schema, refusals in the same conversation), request retries with backoff (`Retry-After`), usage and cost.
  Harnesses configure it like any instance; nothing above the driver changes.

## 11. Architecture

Layers, inner to outer: `am-backend-proto` (types and ports, no IO) ← `am-backend-process` (subprocess plumbing) and
`am-backend-router` ← `am-backend-session` ← the driver crates, which depend on proto and process only. A harness
links the router (and the session layer when it chats) and the drivers it wants; nothing depends on a harness.

| Element | Pattern | Why |
|---|---|---|
| `Driver` → `Instance` | Abstract Factory | a driver makes configured instances; several per driver |
| `Registry` | Registry, Open/Closed | a new driver is registered, never matched by name |
| `Instance`, `Conversational`, `ProcessRunner`, `DuplexRunner`, `TranscriptSource`, `TokenEstimator` | Ports (Dependency Inversion), small traits (Interface Segregation) | the core owns the abstractions; one-shot drivers implement no conversation trait |
| `Router::plan` with `TargetFilter`s | Chain of Responsibility | health and policy checks are filters; a harness adds its own |
| `StreamParser` + `run_streamed` | Template Method | the run loop is shared; each driver parses its own stream |
| `AcpRun` | State machine, sans-IO | the protocol is tested line by line without a process |
| `PermissionResolver`, `TransitionPolicy` | Strategy / Policy object | decisions are pure and swappable |
| `HandoffBuilder`, `Request::new`, `Env`, `FakeInstance` | Builder | values assembled step by step |
| `Sessions` | Facade | open, turn, switch, delegate, close in one place |
| `Place`, the turn lease | RAII guard | a run's slot and a session's turn are released on every path |
| `FakeDriver`, `FakeRunner`, `FakeDuplexRunner` + the conformance suite | Test doubles, Liskov check | every driver passes the same cases as the fake |

## 12. Decisions

- `Policy` tools are one closed enum (Read, Write, Edit, Grep, Glob, Bash, WebSearch, WebFetch); each driver maps it
  onto its program's tool names. A harness never names a program's tools.
- One thread per started run, bounded by `max_concurrent` per instance; a pool can come later behind the same API.
- Routing is one section for every host harness: runners, the models they offer, profiles. The shared code offers
  every mode (driver, `host` with `subagent` or `inline`, `api`); each harness picks its own in its defaults layer.
- Handing a step to the calling session and taking it back is one crate (`am-handout`) for every host harness:
  the contract, how the session runs it, the written check and the pending file; each harness keeps only when it
  pauses, how it resumes and how it checks a result.
- A chat has two ways to run a turn behind one `TurnRunner`: the loop on an API key, or a program with its own loop.
  The host's history is the record for both. The program's session is a shortcut (`Native`), used only while its digest
  of the history still holds; otherwise the turn carries a handoff.
- Every tool call of a chat passes `Dispatch`, whichever way runs the turn, so what may run is decided once. A call
  runs only after the message asking for it is complete and in the history, though a program may send it earlier.
- A driver of a program that chats is proved on recorded runs of the real program (`tests/record.py`), and both ways
  pass one list of cases (`check_runner`).
- A key is never written in a file: an `api` runner names the variable that holds it (`key_env`).
- `Report.raw` stays: the program's own final record, verbatim, beside the normalised fields.
