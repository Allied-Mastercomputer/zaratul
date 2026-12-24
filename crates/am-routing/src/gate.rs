//! The runner keys a harness reads only from files the person trusts, taken from what each driver says of its settings.

use am_backend_proto::DriverInfo;

/// The gated keys of `drivers` as dotted patterns (`runners.*.command`), sorted, each once. A harness adds its own keys
/// and skips them all in a project nobody trusted.
#[must_use]
pub fn gated_keys<'a>(drivers: impl IntoIterator<Item = &'a DriverInfo>) -> Vec<String> {
    let mut keys: Vec<String> = drivers
        .into_iter()
        .flat_map(|d| d.settings)
        .filter(|s| s.gate.is_some())
        .map(|s| format!("runners.*.{}", s.key))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}
