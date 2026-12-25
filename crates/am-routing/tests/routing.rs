//! The routing section end to end: the five setups (CLI only, a key only, hybrid, plugin with subagents, plugin
//! inline), the old router section, the refusals, and a resolved profile driving a router.
#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers: a failed unwrap or a panic is the report")]

use std::sync::Arc;

use am_backend_proto::{Alias, Driver, DriverError, DriverInfo, Effort, Env, Instance, InstanceId, Request, Settings};
use am_backend_router::{Config, Registry, Router};
use am_backend_testkit::FakeDriver;
use am_routing::{from_router_config, resolve, Choice, Layers, Place, Problem, Refused, Resolved, Section, Step};
use serde_json::{json, Value};

/// A fake driver registered under another kind; only `claude-code` takes an effort.
struct Kind(&'static str);

impl Driver for Kind {
    fn info(&self) -> DriverInfo {
        DriverInfo { kind: self.0, effort: self.0 == "claude-code", ..FakeDriver::new().info() }
    }

    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        FakeDriver::new().create(id, settings, env)
    }
}

fn registry(kinds: &[&'static str]) -> Registry {
    kinds.iter().fold(Registry::new(), |r, k| r.with(Kind(k)))
}

const CLI: [&str; 3] = ["claude-code", "dsh", "acp"];
const CLI_AND_API: [&str; 4] = ["claude-code", "dsh", "acp", "api"];

fn alias(s: &str) -> Alias {
    Alias::new(s).unwrap()
}

fn id(s: &str) -> InstanceId {
    InstanceId::new(s).unwrap()
}

fn section(v: Value) -> Section {
    serde_json::from_value(v).unwrap()
}

/// What every host harness starts from: Claude Code's CLI, the calling session, and a plugin profile for it.
fn defaults() -> Section {
    section(json!({
        "runners": {
            "claude": { "kind": "claude-code" },
            "session": { "kind": "host", "host": "claude-code", "dispatch": "subagent" }
        },
        "profiles": {
            "default": { "strong": "claude", "main": "claude", "cheap": "claude" },
            "plugin": { "strong": "session", "main": "session", "cheap": "session" }
        },
        "routing": { "hosts": { "claude-code": "plugin" } }
    }))
}

/// A writing pipeline: an audit that wants a clean context, and an optional chat.
fn writing() -> Vec<Step> {
    vec![
        Step::new("plan", alias("strong")),
        Step::new("write", alias("main")),
        Step::new("audit", alias("strong")).clean(),
        Step::new("summary", alias("cheap")),
        Step::new("chat", alias("agent")).chat().optional(),
    ]
}

/// A knowledge-base pipeline that marks nothing clean-context.
fn kb() -> Vec<Step> {
    vec![
        Step::new("update", alias("main")),
        Step::new("verify", alias("strong")),
        Step::new("classify", alias("cheap")),
    ]
}

fn ok(layers: &Layers, choice: &Choice, steps: &[Step], kinds: &[&'static str], env: &Env) -> Resolved {
    match resolve(layers, choice, steps, &registry(kinds), env) {
        Ok(r) => r,
        Err(e) => panic!("{e}\n{}", e.explain),
    }
}

fn refused(layers: &Layers, choice: &Choice, steps: &[Step], kinds: &[&'static str]) -> Refused {
    match resolve(layers, choice, steps, &registry(kinds), &Env::new()) {
        Ok(r) => panic!("loaded:\n{}", r.explain()),
        Err(e) => e,
    }
}

/// (runner, model) of each target of \`a\`.
fn targets(r: &Resolved, a: &str) -> Vec<(String, Option<String>)> {
    r.route(&alias(a)).unwrap().targets.iter().map(|t| (t.runner.to_string(), t.model.clone())).collect()
}

fn pair(runner: &str, model: &str) -> (String, Option<String>) {
    (runner.to_string(), Some(model.to_string()))
}

#[test]
fn cli_adapters_only_with_a_member_override() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "user",
        section(json!({
            "runners": {
                "dsh-flash": { "kind": "dsh", "profile": "headless", "models": { "main": "provider-a/chat", "cheap": "provider-a/flash" } },
                "agent-cli": { "kind": "acp", "command": "agent-cli", "models": { "cheap": "small-model" } }
            },
            "profiles": { "default": {
                "main": "dsh-flash",
                "cheap": { "runner": "agent-cli", "fallback": ["dsh-flash"] }
            } }
        })),
    );
    let layers = layers.with(
        "member",
        section(json!({ "profiles": { "default": { "main": { "runner": "claude", "model": "opus" } } } })),
    );
    let r = ok(&layers, &Choice::default(), &writing(), &CLI, &Env::new());
    assert_eq!(r.profile(), "default");
    assert_eq!(targets(&r, "strong"), [pair("claude", "opus")]);
    assert_eq!(targets(&r, "main"), [pair("claude", "opus")]);
    assert_eq!(targets(&r, "cheap"), [pair("agent-cli", "small-model"), pair("dsh-flash", "provider-a/flash")]);
    let explain = r.explain().to_string();
    assert!(explain.contains("profiles.default.main (member); model: named in the route"), "{explain}");
    assert!(explain.contains("model: the built-in claude-code table"), "{explain}");
    assert!(explain.contains("warning: alias agent: not routed, so chat is off"), "{explain}");
}

#[test]
fn a_step_that_runs_unrouted_is_neither_off_nor_refused() {
    let layers = Layers::new().with("defaults", defaults());
    let warned = |steps: &[Step]| ok(&layers, &Choice::default(), steps, &CLI, &Env::new()).explain().warnings.clone();
    let unrouted = Step::new("review", alias("extra")).runs_unrouted();
    assert_eq!(warned(std::slice::from_ref(&unrouted)), Vec::<String>::new());
    let optional = Step::new("recap", alias("extra")).optional();
    assert_eq!(warned(&[unrouted.clone(), optional]), ["alias extra: not routed, so recap is off"]);
    let needed = Step::new("fix", alias("extra"));
    let problem = refused(&layers, &Choice::default(), &[unrouted, needed], &CLI).to_string();
    assert!(problem.contains("needed by fix") && !problem.contains("review"), "{problem}");
}

fn key_only() -> Layers {
    Layers::new()
        .with("defaults", defaults())
        .with(
            "user",
            section(json!({
                "runners": { "provider-x": {
                    "kind": "api", "protocol": "openai", "key_env": "PROVIDER_X_KEY",
                    "offers": ["x-reasoner", "x-chat", "x-flash", "x-coder"],
                    "models": { "strong": "x-reasoner", "main": "x-chat", "cheap": "x-flash", "agent": "x-chat" }
                } },
                "profiles": { "direct": { "strong": "provider-x", "main": "provider-x", "cheap": "provider-x", "agent": "provider-x" } }
            })),
        )
        .with("project", section(json!({ "routing": { "profile": "direct" } })))
}

#[test]
fn a_key_only_needs_the_api_driver_for_steps_but_not_for_the_chat() {
    let e = refused(&key_only(), &Choice::default(), &writing(), &CLI);
    assert!(e.problems.iter().all(|p| matches!(p, Problem::NoDriver { .. })), "{e}");
    assert_eq!(e.problems.len(), 3, "{e}");
    let r = ok(&key_only(), &Choice::default(), &writing(), &CLI_AND_API, &Env::new());
    assert_eq!(r.explain().rule, "routing.profile (project)");
    assert_eq!(r.route(&alias("agent")).unwrap().targets[0].place, Place::Chat);
    assert_eq!(r.explain().warnings, ["runner provider-x: PROVIDER_X_KEY is not set"]);
    let chat_only = [Step::new("chat", alias("agent")).chat()];
    ok(&key_only(), &Choice::default(), &chat_only, &CLI, &Env::new());
}

#[test]
fn a_chat_goes_through_a_program_only_where_the_harness_can() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "user",
        section(json!({
            "runners": {
                "mine": { "kind": "claude-code", "models": { "agent": "sonnet" } },
                "key": { "kind": "api", "key_env": "K", "models": { "agent": "x-chat" } }
            },
            "profiles": { "default": { "agent": { "runner": "mine", "fallback": ["key"] } } }
        })),
    );
    let chat = || Step::new("chat", alias("agent"));
    let e = refused(&layers, &Choice::default(), &[chat().chat()], &CLI);
    assert_eq!(e.problems.len(), 1, "{e}");
    assert!(e.to_string().contains("the chat needs a runner of kind api, and runner mine is kind claude-code"), "{e}");
    let r = ok(&layers, &Choice::default(), &[chat().chat_through("claude-code")], &CLI, &Env::new());
    let route = r.route(&alias("agent")).expect("routed");
    let targets: Vec<_> = route.targets.iter().map(|t| (t.kind.as_str(), t.place, t.model.as_deref())).collect();
    assert_eq!(targets, [("claude-code", Place::Chat, Some("sonnet")), ("api", Place::Chat, Some("x-chat"))]);
}

#[test]
fn hybrid_key_and_cli_with_a_fallback_and_its_router_config() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "user",
        section(json!({
            "runners": { "provider-x": {
                "kind": "api", "protocol": "anthropic", "key_env": "PROVIDER_X_KEY", "cache_control": true,
                "models": { "main": "x-chat", "cheap": "x-flash", "agent": "x-chat" }
            } },
            "profiles": { "default": {
                "main": "provider-x",
                "cheap": { "runner": "provider-x", "fallback": ["claude"] },
                "agent": "provider-x"
            } }
        })),
    );
    let env = Env::new().var("PROVIDER_X_KEY", "set");
    let r = ok(&layers, &Choice::default(), &writing(), &CLI_AND_API, &env);
    assert_eq!(r.explain().warnings, Vec::<String>::new());
    assert_eq!(targets(&r, "cheap"), [pair("provider-x", "x-flash"), pair("claude", "haiku")]);
    let config = r.router_config();
    assert_eq!(config.backends.keys().map(InstanceId::as_str).collect::<Vec<_>>(), ["claude", "provider-x"]);
    assert_eq!(config.backends[&id("provider-x")].settings["key_env"], json!("PROVIDER_X_KEY"));
    assert_eq!(config.models.keys().map(Alias::as_str).collect::<Vec<_>>(), ["cheap", "main", "strong"]);
    assert_eq!(config.models[&alias("cheap")].fallback[0].model, "haiku");
}

#[test]
fn plugin_host_with_subagents_is_picked_by_the_caller() {
    let layers = Layers::new().with("defaults", defaults());
    let caller = Choice { caller: Some("claude-code".into()), ..Choice::default() };
    let r = ok(&layers, &caller, &writing(), &CLI, &Env::new());
    assert_eq!(r.profile(), "plugin");
    assert_eq!(r.explain().rule, "the caller is claude-code: routing.hosts.claude-code (defaults)");
    assert_eq!(targets(&r, "strong"), [pair("session", "opus")]);
    assert_eq!(r.explain().rows[0].runs_on, "claude-code session, subagent");
    assert!(r.explain().rows[0].model_from.ends_with("asked of the host, not verified"));
    assert_eq!(r.router_config().models.len(), 0, "handed-out aliases are not router routes");

    let terminal = Choice { profile: Some("plugin".into()), ..Choice::default() };
    let e = refused(&layers, &terminal, &writing(), &CLI);
    assert!(e.problems.iter().all(|p| matches!(p, Problem::NotTheCaller { .. })), "{e}");
    assert!(e.to_string().contains("runs only when claude-code calls (no MCP caller)"), "{e}");
}

fn kb_defaults() -> Section {
    section(json!({
        "runners": { "session-inline": { "kind": "host", "host": "claude-code", "dispatch": "inline" } },
        "profiles": { "plugin": { "strong": "session-inline", "main": "session-inline", "cheap": "session-inline" } }
    }))
}

#[test]
fn plugin_host_inline_for_every_alias_is_a_harness_choice() {
    let layers = Layers::new().with("defaults", defaults()).with("kb defaults", kb_defaults());
    let caller = Choice { caller: Some("claude-code".into()), ..Choice::default() };
    let r = ok(&layers, &caller, &kb(), &CLI, &Env::new());
    assert_eq!(r.explain().warnings, Vec::<String>::new());
    for a in ["main", "strong", "cheap"] {
        assert_eq!(targets(&r, a), [("session-inline".to_string(), None)]);
    }
    assert!(r.explain().to_string().contains("(the calling session's model)"));

    let e = refused(&layers, &caller, &writing(), &CLI);
    assert_eq!(
        e.problems,
        [Problem::CleanStepInline { step: "audit".into(), alias: alias("strong"), runner: id("session-inline") }]
    );
}

#[test]
fn the_old_router_section_is_read_as_a_layer() {
    let old: Config = serde_json::from_value(json!({
        "backends": {
            "local-dsh": { "driver": "dsh", "profile": "headless", "aliases": { "cheap": "provider-a/flash" } },
            "claude": { "driver": "claude-code" }
        },
        "models": {
            "cheap": { "backend": "local-dsh", "model": "provider-a/flash", "fallback": [{ "backend": "claude", "model": "haiku" }] },
            "main": { "backend": "local-dsh", "model": "provider-a/chat" }
        }
    }))
    .unwrap();
    let (layer, hints) = from_router_config(&old);
    assert_eq!(hints.len(), 3);
    let layers = Layers::new().with("defaults", defaults()).with("workspace", layer);
    let r = ok(&layers, &Choice::default(), &kb(), &CLI, &Env::new());
    assert_eq!(targets(&r, "main"), [pair("local-dsh", "provider-a/chat")]);
    assert_eq!(targets(&r, "cheap"), [pair("local-dsh", "provider-a/flash"), pair("claude", "haiku")]);
    assert_eq!(targets(&r, "strong"), [pair("claude", "opus")]);
}

#[test]
fn runner_merges_key_by_key_and_runner_flag_pins_every_alias() {
    let layers = Layers::new()
        .with("defaults", defaults())
        .with("user", section(json!({ "runners": { "claude": { "models": { "cheap": "sonnet" } } } })));
    let pin = Choice { runner: Some(id("claude")), ..Choice::default() };
    let r = ok(&layers, &pin, &kb(), &CLI, &Env::new());
    assert_eq!(r.profile(), "every alias on claude");
    assert_eq!(targets(&r, "cheap"), [pair("claude", "sonnet")]);
    assert_eq!(targets(&r, "strong"), [pair("claude", "opus")]);
    assert_eq!(layers.runner(&id("claude")).unwrap().kind(), Some("claude-code"));
}

#[test]
fn every_problem_is_collected_before_refusing() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "project",
        section(json!({
            "runners": {
                "provider-x": { "kind": "api", "api_key": "written-in-a-file", "models": { "main": "x-chat" } },
                "half": { "max_concurrent": 2 },
                "claude": { "dispatch": "inline" }
            },
            "profiles": { "default": {
                "strong": { "runner": "claude", "model": "big-model" },
                "main": "provider-y",
                "cheap": { "runner": "session", "fallback": ["claude"] }
            } }
        })),
    );
    let both = Choice { profile: Some("default".into()), runner: Some(id("claude")), ..Choice::default() };
    let e = refused(&layers, &Choice::default(), &kb(), &CLI);
    let text = e.to_string();
    for expected in [
        "runners.provider-x.api_key (project): a key is never written in a file",
        "runners.half: no kind in any layer",
        "runners.claude.dispatch (project): only a host runner takes dispatch",
        "runners.provider-x: an api runner needs key_env",
        "alias strong: model big-model is not one runner claude offers (haiku, opus, sonnet)",
        "alias main: runner provider-y is not defined",
        "alias cheap: host runner session can only be a route's one target",
        "alias cheap: runner session runs only when claude-code calls (no MCP caller)",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in\n{text}");
    }
    let e = refused(&Layers::new().with("defaults", defaults()), &both, &kb(), &CLI);
    assert!(matches!(e.problems[0], Problem::ProfileAndRunner { .. }), "{e}");
    let named = Choice { env_profile: Some("fast".into()), ..Choice::default() };
    let e = refused(&Layers::new().with("defaults", defaults()), &named, &kb(), &CLI);
    assert_eq!(e.to_string(), "the routing section is refused (1 problem):\n  profile fast (the profile variable) is not defined (profiles: default, plugin)");
    let unrouted = [Step::new("draft", alias("draft"))];
    let e = refused(&Layers::new().with("defaults", defaults()), &Choice::default(), &unrouted, &CLI);
    assert!(e.to_string().contains("alias draft: not routed in profile default (needed by draft)"), "{e}");
}

#[test]
fn an_effort_reaches_the_runs_that_take_one() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "user",
        section(json!({
            "runners": {
                "flash": { "kind": "dsh", "models": { "cheap": "provider-a/flash" } },
                "provider-x": { "kind": "api", "key_env": "X_KEY", "models": { "agent": "x-chat" } }
            },
            "profiles": { "default": {
                "strong": { "runner": "claude", "effort": "high" },
                "cheap": { "runner": "flash", "effort": "low", "fallback": [{ "runner": "claude", "effort": "medium" }] },
                "agent": { "runner": "provider-x", "effort": "medium" }
            } }
        })),
    );
    let env = Env::new().var("X_KEY", "k");
    let r = ok(&layers, &Choice::default(), &writing(), &CLI, &env);
    let efforts = |a: &str| r.route(&alias(a)).unwrap().targets.iter().map(|t| t.effort).collect::<Vec<_>>();
    assert_eq!(efforts("strong"), [Some(Effort::High)]);
    assert_eq!(efforts("main"), [None]);
    assert_eq!(efforts("cheap"), [None, Some(Effort::Medium)]);
    assert_eq!(efforts("agent"), [Some(Effort::Medium)]);
    assert_eq!(r.explain().warnings, ["alias cheap: effort low is not used on runner flash: a dsh runner takes none"]);
    assert!(r.explain().to_string().contains("opus, high effort"), "{}", r.explain());
    let router = Router::new(&registry(&CLI), r.router_config(), &env).unwrap();
    let request = Request::new("go", alias("strong"), "/".into(), "/tmp/am-routing-test".into());
    assert_eq!(router.plan(request).unwrap().effort, Some(Effort::High));
}

#[test]
fn a_resolved_profile_drives_the_router() {
    let layers = Layers::new().with("defaults", defaults()).with(
        "user",
        section(json!({
            "runners": { "cheap-cli": { "kind": "dsh", "models": { "cheap": "provider-a/flash" } } },
            "profiles": { "default": { "cheap": { "runner": "cheap-cli", "fallback": ["claude"] } } }
        })),
    );
    let r = ok(&layers, &Choice::default(), &kb(), &CLI, &Env::new());
    let router = Router::new(&registry(&CLI), r.router_config(), &Env::new()).unwrap();
    let plan = |a: &str| router.plan(Request::new("go", alias(a), "/".into(), "/tmp/am-routing-test".into())).unwrap();
    assert_eq!(
        (plan("cheap").instance.to_string(), plan("cheap").model),
        ("cheap-cli".to_string(), "provider-a/flash".to_string())
    );
    assert_eq!((plan("strong").instance.to_string(), plan("strong").model), ("claude".to_string(), "opus".to_string()));
    let json = serde_json::to_value(r.explain()).unwrap();
    assert_eq!(json["rows"][0]["runner"], json!("claude"));
}
