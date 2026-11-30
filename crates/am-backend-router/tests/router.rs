//! Routing over fake instances: per-alias routes, fallback, refusals, pinning, limits, cancel.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use am_backend_proto::{Alias, Capabilities, Event, Exit, Grant, Health, InstanceId, Need, Policy, Request, Tool};
use am_backend_proto::{Cancel, Env};
use am_backend_router::{Config, LoadError, Refusal, Registry, RouteError, Router};
use am_backend_testkit::{FakeDriver, FakeInstance, Step};
use serde_json::json;

fn id(s: &str) -> InstanceId {
    InstanceId::new(s).unwrap()
}

fn request(alias: &str) -> Request {
    Request::new("go", Alias::new(alias).unwrap(), "/".into(), "/tmp/am-backend-router-test".into())
}

fn config(v: serde_json::Value) -> Config {
    serde_json::from_value(v).unwrap()
}

fn two() -> (FakeInstance, FakeInstance, Router) {
    let strong = FakeInstance::new(id("claude"))
        .script(vec![Step::Emit(Event::Text { text: "strong".into() }), Step::Exit(Exit::Code(0))]);
    let cheap = FakeInstance::new(id("dsh"))
        .script(vec![Step::Emit(Event::Text { text: "cheap".into() }), Step::Exit(Exit::Code(0))]);
    let registry = Registry::new().with(FakeDriver::new().with(strong.clone()).with(cheap.clone()));
    let router = Router::new(
        &registry,
        config(json!({
            "backends": {
                "claude": { "driver": "fake", "aliases": { "strong": "opus", "cheap": "haiku" } },
                "dsh": { "driver": "fake", "max_concurrent": 1 }
            },
            "models": {
                "strong": { "backend": "claude", "model": "opus" },
                "cheap": { "backend": "dsh", "model": "deepseek-flash", "fallback": [{ "backend": "claude", "model": "haiku" }] }
            }
        })),
        &Env::new(),
    )
    .unwrap();
    (strong, cheap, router)
}

#[test]
fn two_aliases_go_to_two_instances_in_one_run() {
    let (strong, cheap, router) = two();
    for alias in ["strong", "cheap", "strong"] {
        let plan = router.plan(request(alias)).unwrap();
        let report = router.run(&plan, &Cancel::new(), &mut |_| {}).unwrap();
        assert!(report.exit.success());
    }
    assert_eq!(strong.runs().iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["opus", "opus"]);
    assert_eq!(cheap.runs().iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["deepseek-flash"]);
}

#[test]
fn parallel_runs_on_different_instances() {
    let (_, _, router) = two();
    let a = router.start(router.plan(request("strong")).unwrap());
    let b = router.start(router.plan(request("cheap")).unwrap());
    let texts: Vec<String> = [a, b]
        .into_iter()
        .map(|h| {
            let said: Vec<Event> = h.events().collect();
            assert!(h.wait().unwrap().exit.success());
            match &said[0] {
                Event::Text { text } => text.clone(),
                other => panic!("{other:?}"),
            }
        })
        .collect();
    assert_eq!(texts, ["strong", "cheap"]);
}

#[test]
fn a_down_instance_falls_back_and_says_why() {
    let down = FakeInstance::new(id("dsh")).health(Health::missing("no dsh on PATH"));
    let up = FakeInstance::new(id("claude"));
    let registry = Registry::new().with(FakeDriver::new().with(down).with(up.clone()));
    let router = Router::new(
        &registry,
        config(json!({
            "backends": { "claude": { "driver": "fake" }, "dsh": { "driver": "fake" } },
            "models": { "cheap": { "backend": "dsh", "model": "d", "fallback": [{ "backend": "claude", "model": "haiku" }] } }
        })),
        &Env::new(),
    )
    .unwrap();
    let plan = router.plan(request("cheap")).unwrap();
    assert_eq!(plan.instance, id("claude"));
    assert_eq!(plan.model, "haiku");
    assert_eq!(plan.passed_over, [(id("dsh"), Refusal::Unhealthy("no dsh on PATH".into()))]);
}

#[test]
fn a_policy_no_target_can_enforce_is_refused() {
    let loose =
        FakeInstance::new(id("loose")).capabilities(Capabilities { streaming: true, ..Capabilities::default() });
    let registry = Registry::new().with(FakeDriver::new().with(loose));
    let router = Router::new(
        &registry,
        config(json!({
            "backends": { "loose": { "driver": "fake" } },
            "models": { "main": { "backend": "loose", "model": "m" } }
        })),
        &Env::new(),
    )
    .unwrap();
    let mut req = request("main");
    req.policy = Policy { tools: vec![Tool::Read], grants: vec![Grant::ReadTree("/r".into())], ..Policy::default() };
    let err = router.plan(req).unwrap_err();
    let RouteError::Refused { refusals, .. } = &err else { panic!("{err}") };
    assert_eq!(refusals, &[(id("loose"), Refusal::Unmet(vec![Need::Tools, Need::PathGuard]))]);
    assert!(err.to_string().contains("cannot enforce the run's path grants"));
}

#[test]
fn configuration_mistakes_are_named() {
    let registry = Registry::new().with(FakeDriver::new());
    let cases = [
        (json!({ "backends": { "x": { "driver": "nope" } } }), "backends.x: unknown driver \"nope\" (known: fake)"),
        (
            json!({ "models": { "strong": { "backend": "ghost", "model": "m" } } }),
            "models.strong: no backend \"ghost\"",
        ),
        (
            json!({ "backends": { "x": { "driver": "fake", "max_concurrent": 0 } } }),
            "backends.x.max_concurrent: must be at least 1",
        ),
        (
            json!({ "backends": { "x": { "driver": "fake", "colour": "red" } } }),
            "backends.x: instance x: unknown key colour",
        ),
        (
            json!({ "backends": { "x": { "driver": "fake" } }, "models": { "a": { "backend": "x", "model": "" } } }),
            "models.a: the model is empty",
        ),
    ];
    for (value, wanted) in cases {
        let err: LoadError = Router::new(&registry, config(value), &Env::new()).unwrap_err();
        assert!(err.to_string().starts_with(wanted), "{err} / {wanted}");
    }
    let err = Router::new(&registry, Config::default(), &Env::new()).unwrap().plan(request("strong")).unwrap_err();
    assert_eq!(err.to_string(), "no route for alias strong (known: )");
}

#[test]
fn pinning_sends_every_alias_to_one_instance() {
    let (strong, cheap, mut router) = two();
    router.pin(Some(id("claude"))).unwrap();
    let plan = router.plan(request("cheap")).unwrap();
    assert_eq!((plan.instance.as_str(), plan.model.as_str()), ("claude", "haiku"));
    router.run(&plan, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(strong.runs().len(), 1);
    assert_eq!(cheap.runs().len(), 0);
    router.pin(Some(id("dsh"))).unwrap();
    assert!(matches!(router.plan(request("strong")), Err(RouteError::UnpinnedAlias { .. })));
    assert!(router.pin(Some(id("ghost"))).is_err());
}

#[test]
fn max_concurrent_holds_runs_back() {
    let slow =
        FakeInstance::new(id("dsh")).script(vec![Step::Sleep(Duration::from_millis(300)), Step::Exit(Exit::Code(0))]);
    let registry = Registry::new().with(FakeDriver::new().with(slow));
    let router = Arc::new(
        Router::new(
            &registry,
            config(json!({
                "backends": { "dsh": { "driver": "fake", "max_concurrent": 1 } },
                "models": { "cheap": { "backend": "dsh", "model": "d" } }
            })),
            &Env::new(),
        )
        .unwrap(),
    );
    let start = Instant::now();
    let first = router.start(router.plan(request("cheap")).unwrap());
    std::thread::sleep(Duration::from_millis(50));
    let second = router.try_start(router.plan(request("cheap")).unwrap());
    assert!(second.is_err(), "the instance is full");
    let queued = router.start(*second.unwrap_err());
    assert!(first.wait().unwrap().exit.success());
    assert!(queued.wait().unwrap().exit.success());
    assert!(start.elapsed() >= Duration::from_millis(600), "{:?}", start.elapsed());
    let status = router.status();
    assert_eq!((status[0].running, status[0].limit), (0, Some(1)));
}

#[test]
fn a_cancelled_handle_ends_cancelled() {
    let hang = FakeInstance::new(id("x")).script(vec![Step::Hang]);
    let registry = Registry::new().with(FakeDriver::new().with(hang));
    let router = Router::new(
        &registry,
        config(
            json!({ "backends": { "x": { "driver": "fake" } }, "models": { "a": { "backend": "x", "model": "m" } } }),
        ),
        &Env::new(),
    )
    .unwrap();
    let handle = router.start(router.plan(request("a")).unwrap());
    std::thread::sleep(Duration::from_millis(50));
    handle.cancel();
    assert_eq!(handle.wait().unwrap().exit, Exit::Cancelled);
}

#[test]
fn status_lists_instances_and_their_aliases() {
    let (_, _, router) = two();
    let status = router.status();
    assert_eq!(status.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["claude", "dsh"]);
    assert_eq!(status[0].aliases, [Alias::new("strong").unwrap()]);
    assert_eq!(status[1].aliases, [Alias::new("cheap").unwrap()]);
    assert_eq!(status[0].kind, "fake");
}
