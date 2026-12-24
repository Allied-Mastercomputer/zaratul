//! A change written into a file: what it names changes, everything else stays as it was, and what the section reads
//! back is what was asked.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

use am_backend_proto::{Alias, DriverInfo, Effort, InstanceId, SettingGate, SettingInfo, SettingValue, Settings};
use am_routing::{apply, gated_keys, read_section, Change, EditError, RouteRow, RouteTable, TargetRow, TargetTable};
use serde_json::{json, Value};

const FILE: &str = r#"# My machine.
title = "kept"   # not the section's

[runners.claude]
executable = "/opt/claude"   # the one I built
models = { main = "sonnet" } # the usual

# What each step runs on.
[profiles.default]
main = "claude"   # drafts
strong = { runner = "claude", model = "opus" }

[other]
list = [1,   2]
"#;

fn id(s: &str) -> InstanceId {
    InstanceId::new(s).unwrap()
}

fn alias(s: &str) -> Alias {
    Alias::new(s).unwrap()
}

fn keys(v: Value) -> Settings {
    let Value::Object(keys) = v else { unreachable!() };
    keys
}

fn route(runner: &str) -> RouteTable {
    RouteTable { runner: id(runner), model: None, effort: None, fallback: Vec::new() }
}

fn set(name: &str, route: RouteTable) -> Change {
    Change::SetRoute { profile: "default".into(), alias: alias(name), route }
}

fn changed(text: &str, change: &Change) -> String {
    apply(text, change).unwrap()
}

#[test]
fn a_route_changes_only_its_own_line() {
    let new = RouteTable { model: Some("opus".into()), effort: Some(Effort::High), ..route("claude") };
    let text = changed(FILE, &set("main", new));
    let expected = FILE.replace(
        "main = \"claude\"   # drafts",
        "main = { runner = \"claude\", model = \"opus\", effort = \"high\" }   # drafts",
    );
    assert_eq!(text, expected);
}

#[test]
fn a_table_that_is_there_keeps_its_form() {
    let text = changed(FILE, &set("strong", RouteTable { effort: Some(Effort::Low), ..route("claude") }));
    let RouteRow::Table(t) = read_section(&text).unwrap().profiles["default"][&alias("strong")].clone() else {
        unreachable!("a table stays a table")
    };
    assert_eq!((t.model, t.effort), (None, Some(Effort::Low)));
    assert!(text.contains("# drafts") && text.contains("list = [1,   2]"), "{text}");
}

#[test]
fn a_fallback_is_written_as_short_as_it_can_be() {
    let bare = TargetRow::Table(TargetTable::on(id("claude")));
    let full = TargetRow::Table(TargetTable { model: Some("haiku".into()), ..TargetTable::on(id("claude")) });
    let text = changed(FILE, &set("cheap", RouteTable { fallback: vec![bare, full], ..route("other") }));
    let line = text.lines().find(|l| l.starts_with("cheap")).unwrap();
    assert_eq!(line, r#"cheap = { runner = "other", fallback = ["claude", { runner = "claude", model = "haiku" }] }"#);
}

#[test]
fn a_runner_keeps_the_keys_a_change_does_not_name() {
    let change = Change::SetRunner {
        id: id("claude"),
        keys: keys(json!({ "max_concurrent": 2, "models": { "main": "opus", "cheap": "haiku" } })),
    };
    let text = changed(FILE, &change);
    assert!(text.contains("executable = \"/opt/claude\"   # the one I built"), "{text}");
    let row = &read_section(&text).unwrap().runners[&id("claude")];
    assert_eq!(row.max_concurrent, Some(2));
    assert_eq!(row.models[&alias("main")], "opus");
    assert_eq!(row.models[&alias("cheap")], "haiku");
}

#[test]
fn a_null_takes_a_key_out_and_an_empty_runner_goes() {
    let change = |v| Change::SetRunner { id: id("claude"), keys: keys(v) };
    let text = changed(FILE, &change(json!({ "models": { "main": null } })));
    assert!(!text.contains("models"), "{text}");
    let text = changed(&text, &change(json!({ "executable": null })));
    assert!(read_section(&text).unwrap().runners.is_empty(), "{text}");
}

#[test]
fn an_empty_file_takes_every_change_and_gives_it_back() {
    let text = changed(
        "",
        &Change::SetRunner {
            id: id("provider-x"),
            keys: keys(json!({ "kind": "api", "key_env": "X_KEY", "models": { "agent": "x-chat" } })),
        },
    );
    let text = changed(&text, &set("agent", route("provider-x")));
    let text = changed(&text, &Change::UseProfile { profile: Some("default".into()) });
    assert!(!text.contains("[runners]") && !text.contains("[profiles]"), "{text}");
    let text = changed(&text, &Change::UseProfile { profile: None });
    let text = changed(&text, &Change::RemoveRoute { profile: "default".into(), alias: alias("agent") });
    let text = changed(&text, &Change::RemoveRunner { id: id("provider-x") });
    assert_eq!(text.trim(), "");
}

#[test]
fn dotted_and_inline_sections_are_edited_in_place() {
    let text = "profiles.default.main = \"claude\" # mine\nrunners = { claude = { kind = \"claude-code\" } }\n";
    let text = changed(text, &set("main", route("other")));
    assert!(text.contains("profiles.default.main = \"other\" # mine"), "{text}");
    let text = changed(&text, &Change::SetRunner { id: id("claude"), keys: keys(json!({ "max_concurrent": 1 })) });
    assert_eq!(read_section(&text).unwrap().runners[&id("claude")].max_concurrent, Some(1), "{text}");
}

#[test]
fn what_cannot_be_written_is_refused() {
    let runner = |v| Change::SetRunner { id: id("x"), keys: keys(v) };
    let secret = apply(FILE, &runner(json!({ "api_key": "k" }))).unwrap_err();
    assert!(matches!(secret, EditError::Secret { .. }), "{secret}");
    let missing = apply(FILE, &Change::RemoveProfile { profile: "plugin".into() }).unwrap_err();
    assert_eq!(missing.to_string(), "profiles.plugin is not set in this file");
    let unread = apply(FILE, &runner(json!({ "max_concurrent": "two" }))).unwrap_err();
    assert!(matches!(unread, EditError::Section(_)), "{unread}");
    let nested = apply(FILE, &runner(json!({ "models": { "main": ["a", null] } }))).unwrap_err();
    assert_eq!(nested.to_string(), "runners.x.models.main: this value cannot be written");
    assert!(matches!(apply("a = ", &runner(json!({}))).unwrap_err(), EditError::Parse(_)));
    let odd = apply("runners = 3", &runner(json!({ "kind": "api" }))).unwrap_err();
    assert_eq!(odd.to_string(), "runners is not a table in this file");
}

#[test]
fn the_gated_keys_come_from_the_drivers() {
    const SETTINGS: &[SettingInfo] = &[
        SettingInfo {
            key: "command",
            about: "A program.",
            value: SettingValue::List,
            required: true,
            gate: Some(SettingGate::StartsProgram),
        },
        SettingInfo { key: "profile", about: "A name.", value: SettingValue::Text, required: false, gate: None },
    ];
    let one = DriverInfo { kind: "one", title: "One", about: "One.", effort: false, settings: SETTINGS };
    let two = DriverInfo { kind: "two", ..one };
    assert_eq!(gated_keys([&one, &two]), ["runners.*.command"]);
}
