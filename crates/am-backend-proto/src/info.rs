//! What a driver says about itself: its name, whether it takes a thinking effort, and each setting an instance of it
//! may hold. A harness builds its settings form and its list of trust-gated keys from it.

use serde::Serialize;

/// One kind of driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DriverInfo {
    /// The kind configuration names.
    pub kind: &'static str,
    /// Its name for people.
    pub title: &'static str,
    /// What it runs, in a sentence.
    pub about: &'static str,
    /// Its runs take a thinking effort ([`crate::Run::effort`]); a kind without one ignores it.
    pub effort: bool,
    /// Every setting an instance may hold.
    pub settings: &'static [SettingInfo],
}

/// One setting of an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SettingInfo {
    /// The key.
    pub key: &'static str,
    /// What it does and what holds without it, in a sentence.
    pub about: &'static str,
    /// What it takes.
    pub value: SettingValue,
    /// An instance needs it.
    pub required: bool,
    /// Why a harness reads it only from files the person trusts.
    pub gate: Option<SettingGate>,
}

/// What a setting takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingValue {
    /// A text.
    Text,
    /// The path of a file.
    Path,
    /// The name of an environment variable.
    Variable,
    /// Yes or no.
    Flag,
    /// A list of texts.
    List,
    /// One of the words.
    OneOf {
        /// The words.
        words: &'static [&'static str],
    },
}

/// What a setting could do in the hands of a project nobody trusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingGate {
    /// It names a program to start or code to load.
    StartsProgram,
    /// It decides where a key is sent.
    SendsKey,
    /// It takes the program's word for a rule the driver would hold.
    LoosensRules,
}
