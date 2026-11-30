//! The names configuration uses: instance ids and model aliases, checked once when made.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A name that is not a valid instance id or alias.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{kind} {name:?}: use 1 to 64 of a-z, 0-9, '-' and '_', starting with a letter or a digit")]
pub struct NameError {
    /// What the name was for (`instance`, `alias`).
    pub kind: &'static str,
    /// The name as given.
    pub name: String,
}

fn valid(s: &str) -> bool {
    s.len() <= 64
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

macro_rules! name {
    ($name:ident, $kind:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// The name, checked.
            ///
            /// # Errors
            /// The name is empty, too long or holds a character outside a-z, 0-9, '-' and '_'.
            pub fn new(name: impl Into<String>) -> Result<Self, NameError> {
                let name = name.into();
                if valid(&name) {
                    Ok(Self(name))
                } else {
                    Err(NameError { kind: $kind, name })
                }
            }

            /// The name as written.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = NameError;

            fn try_from(name: String) -> Result<Self, NameError> {
                Self::new(name)
            }
        }

        impl From<$name> for String {
            fn from(name: $name) -> String {
                name.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name!(
    InstanceId,
    "instance",
    "One configured backend (`claude`, `dsh-deepseek`): a driver kind with its own settings."
);
name!(
    Alias,
    "alias",
    "A model choice a harness names (`strong`, `cheap`); configuration routes it to an instance and a model."
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert!(InstanceId::new("dsh-deepseek").is_ok());
        assert!(Alias::new("writer_key").is_ok());
        assert!(Alias::new("0cheap").is_ok());
        for bad in ["", "-x", "Strong", "a b", "é", &"x".repeat(65)] {
            assert!(InstanceId::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn serde_checks_too() {
        let id: InstanceId = serde_json::from_str("\"claude\"").unwrap();
        assert_eq!(id.as_str(), "claude");
        assert!(serde_json::from_str::<Alias>("\"Bad Name\"").is_err());
    }
}
