//! The fake driver conforms and plays its script.

use std::time::Duration;

use am_backend_proto::{Alias, Cancel, Driver, Env, Event, Exit, InstanceId, Request, Run, Settings, Usage};
use am_backend_testkit::{conformance, FakeDriver, FakeFixture, FakeInstance, Step};

#[test]
fn the_fake_conforms() {
    conformance::assert_conforms(&FakeFixture);
}

#[test]
fn a_script_plays_and_the_run_is_recorded() {
    let id = InstanceId::new("cheap").unwrap();
    let usage = Usage { input: 5, output: 2, ..Usage::default() };
    let fake = FakeInstance::new(id.clone()).script(vec![
        Step::Emit(Event::Usage { call: Some("m1".into()), model: None, usage }),
        Step::Emit(Event::Usage { call: Some("m1".into()), model: None, usage }),
        Step::Sleep(Duration::from_millis(1)),
        Step::Emit(Event::Text { text: "done".into() }),
        Step::Exit(Exit::Code(0)),
    ]);
    let driver = FakeDriver::new().with(fake.clone());
    let instance = driver.create(id.clone(), &Settings::new(), &Env::new()).unwrap();
    let mut request = Request::new("go", Alias::new("cheap").unwrap(), "/".into(), "/tmp/x".into());
    request.label = "001.write.1".into();
    let run = Run { request: &request, instance: &id, model: "deepseek-flash", effort: None };
    let mut events = Vec::new();
    let report = instance.run(&run, &Cancel::new(), &mut |e| events.push(e)).unwrap();
    assert!(report.exit.success());
    assert_eq!(report.usage.total(), 7);
    assert_eq!(events.len(), 3);
    let seen = fake.runs();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].label, "001.write.1");
    assert_eq!(seen[0].model, "deepseek-flash");
}

#[test]
fn unknown_settings_are_refused() {
    let mut settings = Settings::new();
    settings.insert("colour".into(), serde_json::json!("red"));
    let err = FakeDriver::new().create(InstanceId::new("x").unwrap(), &settings, &Env::new()).err().unwrap();
    assert!(err.to_string().contains("unknown key colour"));
}

#[test]
fn a_failure_is_an_error() {
    let id = InstanceId::new("x").unwrap();
    let fake = FakeInstance::new(id.clone()).script(vec![Step::Fail("broken stream".into())]);
    let request = Request::new("go", Alias::new("a").unwrap(), "/".into(), "/tmp/x".into());
    let run = Run { request: &request, instance: &id, model: "m", effort: None };
    let err = am_backend_proto::Instance::run(&fake, &run, &Cancel::new(), &mut |_| {}).unwrap_err();
    assert_eq!(err.to_string(), "broken stream");
}
