//! What refuses a profile: every problem, collected before refusing, each naming the key and what to do.

use std::fmt;

use am_backend_proto::{Alias, InstanceId};

use crate::Explain;

/// One problem in the routing section or in the profile a run picked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    /// A runner holds a key in a file.
    #[error(
        "runners.{runner}.{key} ({layer}): a key is never written in a file; set key_env to the variable that holds it"
    )]
    SecretInFile {
        /// The runner.
        runner: InstanceId,
        /// The key.
        key: String,
        /// The layer.
        layer: String,
    },
    /// A runner's model is empty.
    #[error("runners.{runner}.models.{alias} ({layer}): must be a model id, not empty")]
    EmptyModel {
        /// The runner.
        runner: InstanceId,
        /// The alias.
        alias: Alias,
        /// The layer.
        layer: String,
    },
    /// Both `--profile` and `--runner` were given.
    #[error("--profile {profile} and --runner {runner} name two choices; give one")]
    ProfileAndRunner {
        /// The profile named.
        profile: String,
        /// The runner named.
        runner: InstanceId,
    },
    /// The picked profile is in no layer.
    #[error("profile {profile} ({rule}) is not defined (profiles: {known})")]
    UnknownProfile {
        /// The profile.
        profile: String,
        /// The rule that picked it.
        rule: String,
        /// The profiles there are.
        known: String,
    },
    /// An alias a step needs has no route.
    #[error("alias {alias}: not routed in profile {profile} (needed by {steps})")]
    NotRouted {
        /// The alias.
        alias: Alias,
        /// The profile.
        profile: String,
        /// The steps that use it.
        steps: String,
    },
    /// A route names a runner no layer defines.
    #[error("alias {alias}: runner {runner} is not defined (runners: {known})")]
    UnknownRunner {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
        /// The runners there are.
        known: String,
    },
    /// A runner has no kind in any layer.
    #[error("runners.{runner}: no kind in any layer (a driver kind: {known}; or host)")]
    NoKind {
        /// The runner.
        runner: InstanceId,
        /// The driver kinds registered.
        known: String,
    },
    /// A step goes to a kind with no driver here.
    #[error("alias {alias}: runner {runner} is kind {kind}, which has no driver here (drivers: {known})")]
    NoDriver {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
        /// Its kind.
        kind: String,
        /// The driver kinds registered.
        known: String,
    },
    /// The chat goes to a runner of a kind it cannot go through.
    #[error("alias {alias}: the chat needs a runner of kind {can}, and runner {runner} is kind {kind}")]
    ChatCannotUse {
        /// The kinds it can use.
        can: String,
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
        /// Its kind.
        kind: String,
    },
    /// A route names a model its runner does not offer.
    #[error("alias {alias}: model {model} is not one runner {runner} offers ({offers})")]
    NotOffered {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
        /// The model.
        model: String,
        /// The models it offers.
        offers: String,
    },
    /// A runner has no model for the alias and the route names none.
    #[error("alias {alias}: runner {runner} has no model for {alias}; add runners.{runner}.models.{alias} or name a model in the route")]
    NoModel {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
    },
    /// A host runner without the harness it stands for.
    #[error("runners.{runner}: a host runner needs host = \"<the calling harness>\"")]
    HostMissing {
        /// The runner.
        runner: InstanceId,
    },
    /// `host` or `dispatch` on a runner that is not a host runner.
    #[error("runners.{runner}.{key} ({layer}): only a host runner takes {key}")]
    HostKeyOnOther {
        /// The runner.
        runner: InstanceId,
        /// The key.
        key: &'static str,
        /// The layer.
        layer: String,
    },
    /// A host runner while another harness, or none, called.
    #[error("alias {alias}: runner {runner} runs only when {host} calls ({caller})")]
    NotTheCaller {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
        /// The harness it stands for.
        host: String,
        /// Who called.
        caller: String,
    },
    /// A host runner in a route with other targets.
    #[error(
        "alias {alias}: host runner {runner} can only be a route's one target; a handed-out step cannot fail over"
    )]
    HostWithFallback {
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
    },
    /// A step the harness marks clean-context reaches an inline runner.
    #[error("step {step} needs a clean context; alias {alias} reaches inline runner {runner}")]
    CleanStepInline {
        /// The step.
        step: String,
        /// The alias.
        alias: Alias,
        /// The runner.
        runner: InstanceId,
    },
    /// An API runner without `key_env`.
    #[error("runners.{runner}: an api runner needs key_env, the variable that holds the key")]
    NoKeyEnv {
        /// The runner.
        runner: InstanceId,
    },
}

/// A profile refused: every problem, and the explain view as far as it got.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    /// The problems, in the order found.
    pub problems: Vec<Problem>,
    /// What the profile would do.
    pub explain: Box<Explain>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the routing section is refused ({} problem", self.problems.len())?;
        if self.problems.len() != 1 {
            f.write_str("s")?;
        }
        f.write_str("):")?;
        for p in &self.problems {
            write!(f, "\n  {p}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Refused {}
