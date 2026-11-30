//! Reading an instance's settings: each key a driver knows, typed, and an error for any key it does not.

use std::path::PathBuf;

use serde_json::Value;

use crate::{DriverError, InstanceId, Settings};

/// Reads one instance's settings; [`SettingsReader::finish`] refuses the keys no read asked for.
#[derive(Debug)]
pub struct SettingsReader<'a> {
    id: &'a InstanceId,
    settings: &'a Settings,
    known: Vec<&'static str>,
}

impl<'a> SettingsReader<'a> {
    /// A reader over `settings` of instance `id`.
    #[must_use]
    pub fn new(id: &'a InstanceId, settings: &'a Settings) -> SettingsReader<'a> {
        SettingsReader { id, settings, known: Vec::new() }
    }

    fn error(&self, message: String) -> DriverError {
        DriverError::Settings { instance: self.id.to_string(), message }
    }

    fn take(&mut self, key: &'static str) -> Option<&'a Value> {
        self.known.push(key);
        self.settings.get(key)
    }

    /// The text of `key`, when set.
    ///
    /// # Errors
    /// The value is not a non-empty string.
    pub fn string(&mut self, key: &'static str) -> Result<Option<String>, DriverError> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
            Some(_) => Err(self.error(format!("{key} must be a non-empty string"))),
        }
    }

    /// The path of `key`, when set.
    ///
    /// # Errors
    /// The value is not a non-empty string.
    pub fn path(&mut self, key: &'static str) -> Result<Option<PathBuf>, DriverError> {
        Ok(self.string(key)?.map(PathBuf::from))
    }

    /// The yes/no of `key`, when set.
    ///
    /// # Errors
    /// The value is not a boolean.
    pub fn boolean(&mut self, key: &'static str) -> Result<Option<bool>, DriverError> {
        match self.take(key) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(self.error(format!("{key} must be true or false"))),
        }
    }

    /// The texts of `key` (empty when unset).
    ///
    /// # Errors
    /// The value is not a list of non-empty strings.
    pub fn strings(&mut self, key: &'static str) -> Result<Vec<String>, DriverError> {
        match self.take(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| self.error(format!("{key} must be a list of non-empty strings"))),
            Some(_) => Err(self.error(format!("{key} must be a list of non-empty strings"))),
        }
    }

    /// Refuse every key no read asked for.
    ///
    /// # Errors
    /// A key the driver does not know, naming the keys it knows.
    pub fn finish(self) -> Result<(), DriverError> {
        if let Some(key) = self.settings.keys().find(|k| !self.known.contains(&k.as_str())) {
            let known = if self.known.is_empty() { "none".to_string() } else { self.known.join(", ") };
            return Err(self.error(format!("unknown key {key} (known: {known})")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_typed_and_unknown_ones_refused() {
        let id = InstanceId::new("x").unwrap();
        let Value::Object(s) = json!({"exe": "/bin/x", "list": ["a", "b"], "bad": 3}) else { unreachable!() };
        let mut r = SettingsReader::new(&id, &s);
        assert_eq!(r.path("exe").unwrap(), Some(PathBuf::from("/bin/x")));
        assert_eq!(r.strings("list").unwrap(), ["a", "b"]);
        assert_eq!(r.string("absent").unwrap(), None);
        assert_eq!(r.finish().unwrap_err().to_string(), "instance x: unknown key bad (known: exe, list, absent)");
        let mut r = SettingsReader::new(&id, &s);
        assert_eq!(r.string("bad").unwrap_err().to_string(), "instance x: bad must be a non-empty string");
    }
}
