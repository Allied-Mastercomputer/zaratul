//! What a harness lets a driver see of the machine: variables and executable paths. Drivers read nothing else.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The variables and executables a harness passes to its drivers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    vars: BTreeMap<String, String>,
    executables: BTreeMap<String, PathBuf>,
}

impl Env {
    /// Nothing passed.
    #[must_use]
    pub fn new() -> Env {
        Env::default()
    }

    /// The same with the variable `name` set; a child program inherits it.
    #[must_use]
    pub fn var(mut self, name: impl Into<String>, value: impl Into<String>) -> Env {
        self.vars.insert(name.into(), value.into());
        self
    }

    /// The same with the program `name` (`claude`, `dsh`) found at `path`.
    #[must_use]
    pub fn executable(mut self, name: impl Into<String>, path: impl Into<PathBuf>) -> Env {
        self.executables.insert(name.into(), path.into());
        self
    }

    /// The variable `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// Every variable, in name order.
    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Where the program `name` is, when the harness said.
    #[must_use]
    pub fn executable_of(&self, name: &str) -> Option<&Path> {
        self.executables.get(name).map(PathBuf::as_path)
    }

    /// The `PATH` the harness passed, split.
    #[must_use]
    pub fn path_dirs(&self) -> Vec<PathBuf> {
        self.get("PATH").map_or_else(Vec::new, |p| p.split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect())
    }
}
