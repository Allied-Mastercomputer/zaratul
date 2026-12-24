//! A driver's description against what its instances read.

use am_backend_proto::{Driver, Env, InstanceId, SettingValue, Settings};
use serde_json::{json, Value};

/// A key no driver has.
const UNKNOWN: &str = "no-such-setting";

/// Check that `driver` describes exactly the settings its instances read, in the order they are read.
///
/// # Panics
/// It does not: the message says what differs.
#[allow(clippy::panic, clippy::expect_used, reason = "a test's assertion")]
pub fn assert_settings_described(driver: &dyn Driver) {
    let info = driver.info();
    let mut settings: Settings = info
        .settings
        .iter()
        .map(|s| {
            let value = match s.value {
                SettingValue::Text | SettingValue::Path | SettingValue::Variable => json!("x"),
                SettingValue::Flag => json!(true),
                SettingValue::List => json!(["x"]),
                SettingValue::OneOf { words } => json!(words[0]),
            };
            (s.key.to_string(), value)
        })
        .collect();
    let id = InstanceId::new("described").expect("a plain word is an id");
    if let Err(e) = driver.create(id.clone(), &settings, &Env::new()) {
        panic!("{}: a described setting is refused: {e}", info.kind);
    }
    settings.insert(UNKNOWN.to_string(), Value::Null);
    let Err(refusal) = driver.create(id, &settings, &Env::new()) else {
        panic!("{}: a setting nobody described is taken", info.kind);
    };
    let known = info.settings.iter().map(|s| s.key).collect::<Vec<_>>().join(", ");
    let refusal = refusal.to_string();
    assert!(refusal.contains(&format!("(known: {known})")), "{}: described {known}; {refusal}", info.kind);
}
