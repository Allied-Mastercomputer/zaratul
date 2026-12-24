//! An API instance's settings.

use am_backend_proto::{
    DriverError, DriverInfo, InstanceId, SettingGate, SettingInfo, SettingValue, Settings, SettingsReader,
};

/// The kind configuration names.
pub const KIND: &str = "api";

/// The client and its settings. It answers model calls, so it serves a chat; it runs no step of its own.
pub const INFO: DriverInfo = DriverInfo {
    kind: KIND,
    title: "API key",
    about:
        "Calls a provider over HTTP with a key read from an environment variable. It serves the chat, not the steps.",
    effort: true,
    settings: &[
        SettingInfo {
            key: "protocol",
            about: "What the endpoint speaks; openai when unset, which most gateways and local servers speak too.",
            value: SettingValue::OneOf { words: &["openai", "anthropic"] },
            required: false,
            gate: None,
        },
        SettingInfo {
            key: "base_url",
            about: "The endpoint; the protocol's own when unset. The key is sent there.",
            value: SettingValue::Text,
            required: false,
            gate: Some(SettingGate::SendsKey),
        },
        SettingInfo {
            key: "key_env",
            about: "The environment variable that holds the key; the key itself is never written in a file.",
            value: SettingValue::Variable,
            required: true,
            gate: None,
        },
        SettingInfo {
            key: "cache_control",
            about: "Ask the provider to cache the start of the prompt; no when unset, since some providers refuse it.",
            value: SettingValue::Flag,
            required: false,
            gate: None,
        },
    ],
};

/// The wire protocol of an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// `OpenAI`'s chat completions, which most gateways and local servers speak.
    OpenAi,
    /// Anthropic's messages API.
    Anthropic,
}

/// What an API instance is configured with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiSettings {
    /// The protocol.
    pub protocol: Protocol,
    /// The endpoint, ending in `/` (`None`: the protocol's own).
    pub base_url: Option<String>,
    /// The variable holding the key.
    pub key_env: String,
    /// The model ids offered.
    pub models: Vec<String>,
    /// Ask the provider to cache the prompt prefix (`cache_control`): on Anthropic's protocol a breakpoint after the
    /// system prompt; on an `OpenAI`-compatible gateway the top-level field that places it on the last cacheable
    /// block. Off by default: providers that cache on their own need nothing, and some refuse the field.
    pub cache_control: bool,
}

impl ApiSettings {
    /// The settings of instance `id`.
    ///
    /// # Errors
    /// A key is unknown, missing (`key_env`) or of the wrong type, or the protocol is not one of the known ones.
    pub fn read(id: &InstanceId, settings: &Settings) -> Result<ApiSettings, DriverError> {
        let mut reader = SettingsReader::new(id, settings);
        let protocol = reader.string("protocol")?;
        let base_url = reader.string("base_url")?;
        let key_env = reader.string("key_env")?;
        let models = reader.strings("models")?;
        let cache_control = reader.boolean("cache_control")?.unwrap_or(false);
        reader.finish()?;
        let error = |message: String| DriverError::Settings { instance: id.to_string(), message };
        let protocol = match protocol.as_deref() {
            None | Some("openai") => Protocol::OpenAi,
            Some("anthropic") => Protocol::Anthropic,
            Some(other) => return Err(error(format!("protocol must be openai or anthropic, not {other}"))),
        };
        let key_env = key_env.ok_or_else(|| error("key_env is required: the variable holding the key".into()))?;
        let base_url = base_url.map(|u| if u.ends_with('/') { u } else { format!("{u}/") });
        Ok(ApiSettings { protocol, base_url, key_env, models, cache_control })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn read(v: Value) -> Result<ApiSettings, DriverError> {
        let Value::Object(s) = v else { unreachable!() };
        ApiSettings::read(&InstanceId::new("free").unwrap(), &s)
    }

    #[test]
    fn every_described_setting_is_read() {
        let all =
            json!({"protocol": "openai", "base_url": "https://example.test/v1", "key_env": "K", "cache_control": true});
        let described: Vec<&str> = INFO.settings.iter().map(|s| s.key).collect();
        assert_eq!(described.len(), all.as_object().unwrap().len());
        assert!(described.iter().all(|k| all.get(k).is_some()), "{described:?}");
        read(all).unwrap();
        // `models` is the alias table of a runner, which the routing section reads itself
        let err = read(json!({"key_env": "K", "no-such": 1})).unwrap_err().to_string();
        assert!(err.contains("(known: protocol, base_url, key_env, models, cache_control)"), "{err}");
    }

    #[test]
    fn settings_are_read_with_defaults() {
        let s = read(json!({"base_url": "https://example.test/v1", "key_env": "K", "models": ["m"]})).unwrap();
        assert_eq!(s.protocol, Protocol::OpenAi);
        assert_eq!(s.base_url.as_deref(), Some("https://example.test/v1/"));
        assert_eq!(s.models, ["m"]);
        assert!(!s.cache_control);
        assert!(read(json!({"key_env": "K", "cache_control": true})).unwrap().cache_control);
    }

    #[test]
    fn a_missing_key_variable_or_bad_protocol_is_refused() {
        assert!(read(json!({})).unwrap_err().to_string().contains("key_env is required"));
        let err = read(json!({"key_env": "K", "protocol": "grpc"})).unwrap_err().to_string();
        assert!(err.contains("protocol must be openai or anthropic"), "{err}");
    }
}
