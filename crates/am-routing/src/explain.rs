//! The explain view: the profile and the rule that picked it, then one row per target (alias, runner, where it runs,
//! model, where the route and the model came from), then the problems and warnings.

use std::fmt;

use am_backend_proto::{Alias, Effort, InstanceId};
use serde::Serialize;

/// The explain view of one run's routing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Explain {
    /// The layer names, lowest first.
    pub layers: Vec<String>,
    /// The profile.
    pub profile: String,
    /// Why it was picked.
    pub rule: String,
    /// The harness that called over MCP, when one did.
    pub caller: Option<String>,
    /// One row per target.
    pub rows: Vec<Row>,
    /// What refuses the profile.
    pub problems: Vec<String>,
    /// What is worth knowing but refuses nothing.
    pub warnings: Vec<String>,
}

/// One target of one alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// The alias.
    pub alias: Alias,
    /// 0 for the first target, n for the n-th fallback.
    pub fallback: usize,
    /// The runner.
    pub runner: InstanceId,
    /// Where it runs: the kind, or the calling session and how.
    pub runs_on: String,
    /// The model, or the calling session's.
    pub model: String,
    /// The thinking effort (`None`: the model's default).
    pub effort: Option<Effort>,
    /// Where the route came from.
    pub route_from: String,
    /// Where the model came from.
    pub model_from: String,
}

impl fmt::Display for Explain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let caller = self.caller.as_deref().unwrap_or("none");
        writeln!(f, "profile: {}   because: {}   (MCP caller: {caller})", self.profile, self.rule)?;
        writeln!(f, "layers: {}", self.layers.join(" -> "))?;
        let label = |r: &Row| if r.fallback == 0 { r.alias.to_string() } else { format!("  fallback {}", r.fallback) };
        let model = |r: &Row| match r.effort {
            Some(e) => format!("{}, {} effort", r.model, e.as_str()),
            None => r.model.clone(),
        };
        let width =
            |get: &dyn Fn(&Row) -> usize, head: &str| self.rows.iter().map(get).max().unwrap_or(0).max(head.len());
        let alias_w = width(&|r| label(r).len(), "alias");
        let runner_w = width(&|r| r.runner.as_str().len(), "runner");
        let runs_w = width(&|r| r.runs_on.len(), "runs on");
        let model_w = width(&|r| model(r).len(), "model");
        writeln!(
            f,
            "  {:alias_w$}  {:runner_w$}  {:runs_w$}  {:model_w$}  why",
            "alias", "runner", "runs on", "model"
        )?;
        for r in &self.rows {
            let why = if r.fallback == 0 {
                format!("{}; model: {}", r.route_from, r.model_from)
            } else {
                format!("model: {}", r.model_from)
            };
            writeln!(
                f,
                "  {:alias_w$}  {:runner_w$}  {:runs_w$}  {:model_w$}  {why}",
                label(r),
                r.runner.as_str(),
                r.runs_on,
                model(r)
            )?;
        }
        for p in &self.problems {
            writeln!(f, "  problem: {p}")?;
        }
        for w in &self.warnings {
            writeln!(f, "  warning: {w}")?;
        }
        Ok(())
    }
}
