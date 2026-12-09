//! An API instance's settings.

use am_backend_proto::{DriverError, InstanceId, Settings, SettingsReader};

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
