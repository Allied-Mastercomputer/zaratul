//! Resolving the picked profile against the harness's step table: every check runs and every problem is collected
//! before the whole profile is refused; nothing is half-read.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Effort, Env, InstanceId};
use am_backend_router::Registry;

use crate::explain::Row;
use crate::layers::{API, BUILT_IN, HOST};
use crate::resolved::{AliasRoute, Place, Resolution};
use crate::section::{Dispatch, RouteRow, TargetTable};
use crate::select::select;
use crate::{Choice, Explain, Layers, Problem, Refused, Resolved, Rule, Sourced};

/// Who uses an alias.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Consumer {
    /// A model step: it runs on a router driver or is handed out to the calling session.
    #[default]
    Step,
    /// The in-app chat: it talks to an `api` runner through the model client, or to a program the harness can chat
    /// through ([`Step::chat_through`]).
    Chat,
}

/// One entry of the step table a harness passes: what uses which alias, and what the harness asks of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The step's name, for messages.
    pub name: String,
    /// The alias it runs on.
    pub alias: Alias,
    /// Who uses the alias.
    pub consumer: Consumer,
    /// The harness wants it in a clean context, so never on an inline host runner.
    pub clean: bool,
    /// The step is off when its alias is not routed, instead of refusing the profile.
    pub optional: bool,
    /// The step runs without a route too, on a default of the harness's own.
    pub runs_unrouted: bool,
    /// The runner kinds the chat can go through besides `api`.
    pub chat_kinds: Vec<String>,
}

impl Step {
    /// A model step on `alias`.
    #[must_use]
    pub fn new(name: impl Into<String>, alias: Alias) -> Step {
        Step {
            name: name.into(),
            alias,
            consumer: Consumer::Step,
            clean: false,
            optional: false,
            runs_unrouted: false,
            chat_kinds: Vec::new(),
        }
    }

    /// The same needing a clean context.
    #[must_use]
    pub fn clean(mut self) -> Step {
        self.clean = true;
        self
    }

    /// The same off when its alias is not routed.
    #[must_use]
    pub fn optional(mut self) -> Step {
        self.optional = true;
        self
    }

    /// The same running on a default of the harness's own when its alias is not routed.
    #[must_use]
    pub fn runs_unrouted(mut self) -> Step {
        self.runs_unrouted = true;
        self
    }

    /// The same used by the in-app chat.
    #[must_use]
    pub fn chat(mut self) -> Step {
        self.consumer = Consumer::Chat;
        self
    }

    /// The same chat, which the harness can also hold through a runner of `kind` (a program that keeps its own loop).
    #[must_use]
    pub fn chat_through(mut self, kind: impl Into<String>) -> Step {
        self.chat_kinds.push(kind.into());
        self.chat()
    }
}

/// Pick the profile `choice` names over `layers`, and resolve every alias `steps` use against the drivers
/// `registry` holds and the variables in `env`.
///
/// # Errors
/// [`Refused`] with every problem found and the explain view as far as it got.
pub fn resolve(
    layers: &Layers,
    choice: &Choice,
    steps: &[Step],
    registry: &Registry,
    env: &Env,
) -> Result<Resolved, Refused> {
    let kinds: Vec<String> = registry.kinds().into_iter().filter(|k| *k != HOST).map(str::to_string).collect();
    let mut problems = layers.problems.clone();
    let mut warnings = Vec::new();
    check_runners(layers, &kinds, &mut problems);
    if let (Some(profile), Some(runner)) = (&choice.profile, &choice.runner) {
        problems.push(Problem::ProfileAndRunner { profile: profile.clone(), runner: runner.clone() });
    }
    let mut aliases: Vec<&Alias> = Vec::new();
    for s in steps {
        if !aliases.contains(&&s.alias) {
            aliases.push(&s.alias);
        }
    }
    let (name, rule) = select(layers, choice);
    let (profile, routes) = profile_routes(layers, name, &rule, &aliases, &mut problems);
    let known = routes.is_some();
    let routes = routes.unwrap_or_default();
    let mut resolved = BTreeMap::new();
    let mut rows = Vec::new();
    for alias in aliases {
        let users: Vec<&Step> = steps.iter().filter(|s| &s.alias == alias).collect();
        let Some(route) = routes.get(alias) else {
            let without: Vec<&&Step> = users.iter().filter(|s| !s.runs_unrouted).collect();
            let names = without.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ");
            if without.iter().any(|s| !s.optional) {
                if known {
                    problems.push(Problem::NotRouted { alias: alias.clone(), profile: profile.clone(), steps: names });
                }
            } else if !without.is_empty() {
                warnings.push(format!("alias {alias}: not routed, so {names} is off"));
            }
            continue;
        };
        let from = if matches!(rule, Rule::Runner { .. }) {
            route.layer.clone()
        } else {
            format!("profiles.{profile}.{alias} ({})", route.layer)
        };
        let ctx = Ctx { layers, choice, registry, kinds: &kinds, env, alias, users: &users };
        let targets = route.value.targets();
        let mut out = Vec::new();
        for (i, named) in targets.iter().enumerate() {
            let Some(t) = ctx.target(named, targets.len(), &mut problems, &mut warnings) else {
                continue;
            };
            rows.push(Row {
                alias: alias.clone(),
                fallback: i,
                runner: t.runner.clone(),
                runs_on: ctx.runs_on(&t),
                model: t.model.clone().unwrap_or_else(|| "(the calling session's model)".into()),
                route_from: from.clone(),
                model_from: t.model_from.clone(),
                effort: t.effort,
            });
            out.push(t);
        }
        resolved.insert(alias.clone(), AliasRoute { targets: out, from });
    }
    dedup(&mut problems);
    dedup(&mut warnings);
    let explain = Explain {
        layers: layers.names.clone(),
        profile: profile.clone(),
        rule: rule.to_string(),
        caller: choice.caller.clone(),
        rows,
        problems: problems.iter().map(ToString::to_string).collect(),
        warnings,
    };
    if !problems.is_empty() {
        return Err(Refused { problems, explain: Box::new(explain) });
    }
    Ok(Resolved { profile, rule, routes: resolved, runners: layers.runners.clone(), kinds, explain })
}

/// The profile's label and its routes (`None`: the named profile is in no layer).
fn profile_routes(
    layers: &Layers,
    name: Option<String>,
    rule: &Rule,
    aliases: &[&Alias],
    problems: &mut Vec<Problem>,
) -> (String, Option<BTreeMap<Alias, Sourced<RouteRow>>>) {
    match (name, rule) {
        (Some(name), _) => {
            let routes = layers.profiles.get(&name).cloned();
            if routes.is_none() {
                let known = layers.profiles.keys().cloned().collect::<Vec<_>>().join(", ");
                problems.push(Problem::UnknownProfile { profile: name.clone(), rule: rule.to_string(), known });
            }
            (name, routes)
        }
        (None, Rule::Runner { runner }) => {
            let from = format!("--runner {runner}");
            let routes = aliases
                .iter()
                .map(|a| ((*a).clone(), Sourced { value: RouteRow::Runner(runner.clone()), layer: from.clone() }))
                .collect();
            (format!("every alias on {runner}"), Some(routes))
        }
        (None, _) => (String::new(), None),
    }
}

/// What resolving one alias's targets needs.
struct Ctx<'a> {
    layers: &'a Layers,
    choice: &'a Choice,
    registry: &'a Registry,
    kinds: &'a [String],
    env: &'a Env,
    alias: &'a Alias,
    users: &'a [&'a Step],
}

impl Ctx<'_> {
    /// One target, checked; `None` when its runner is missing or has no kind.
    fn target(
        &self,
        asked: &TargetTable,
        count: usize,
        problems: &mut Vec<Problem>,
        warnings: &mut Vec<String>,
    ) -> Option<Resolution> {
        let alias = self.alias;
        let (id, named) = (&asked.runner, asked.model.as_ref());
        let Some(runner) = self.layers.runners.get(id) else {
            let known = self.layers.runners.keys().map(InstanceId::as_str).collect::<Vec<_>>().join(", ");
            problems.push(Problem::UnknownRunner { alias: alias.clone(), runner: id.clone(), known });
            return None;
        };
        let kind = runner.kind()?;
        let chat = self.users.iter().all(|s| s.consumer == Consumer::Chat);
        let place = if runner.is_host() {
            let host = runner.host().unwrap_or_default();
            if count > 1 {
                problems.push(Problem::HostWithFallback { alias: alias.clone(), runner: id.clone() });
            }
            if self.choice.caller.as_deref() != Some(host) {
                let caller = self
                    .choice
                    .caller
                    .as_ref()
                    .map_or_else(|| "no MCP caller".to_string(), |c| format!("the caller is {c}"));
                problems.push(Problem::NotTheCaller {
                    alias: alias.clone(),
                    runner: id.clone(),
                    host: host.to_string(),
                    caller,
                });
            }
            let dispatch = runner.dispatch();
            if dispatch == Dispatch::Inline {
                for s in self.users.iter().filter(|s| s.clean) {
                    problems.push(Problem::CleanStepInline {
                        step: s.name.clone(),
                        alias: alias.clone(),
                        runner: id.clone(),
                    });
                }
            }
            Place::Host { dispatch }
        } else if chat {
            let through = |k: &str| k == API || self.users.iter().all(|s| s.chat_kinds.iter().any(|own| own == k));
            if !through(kind) {
                let mut can: Vec<&str> = vec![API];
                can.extend(self.users.iter().flat_map(|s| &s.chat_kinds).map(String::as_str).filter(|k| through(k)));
                problems.push(Problem::ChatCannotUse {
                    alias: alias.clone(),
                    runner: id.clone(),
                    kind: kind.to_string(),
                    can: can.join(" or "),
                });
            }
            Place::Chat
        } else {
            if !self.kinds.iter().any(|k| k == kind) {
                let known = self.kinds.join(", ");
                problems.push(Problem::NoDriver {
                    alias: alias.clone(),
                    runner: id.clone(),
                    kind: kind.to_string(),
                    known,
                });
            }
            Place::Driver
        };
        let (model, model_from) = if place == (Place::Host { dispatch: Dispatch::Inline }) {
            (None, "inline: the calling session writes the step on its own model".to_string())
        } else if let Some(model) = named {
            let offers = runner.offers();
            if !offers.contains(model) {
                let offers = offers.join(", ");
                problems.push(Problem::NotOffered {
                    alias: alias.clone(),
                    runner: id.clone(),
                    model: model.clone(),
                    offers,
                });
            }
            (Some(model.clone()), "named in the route".to_string())
        } else if let Some(m) = runner.models().get(alias) {
            let from = if m.layer == BUILT_IN {
                format!("the built-in {} table", runner.host().unwrap_or(kind))
            } else {
                format!("runners.{id}.models.{alias} ({})", m.layer)
            };
            (Some(m.value.clone()), from)
        } else {
            problems.push(Problem::NoModel { alias: alias.clone(), runner: id.clone() });
            (None, String::new())
        };
        let model_from = if place == (Place::Host { dispatch: Dispatch::Subagent }) {
            format!("{model_from}; asked of the host, not verified")
        } else {
            model_from
        };
        if let Some(var) = runner.text("key_env").filter(|var| kind == API && self.env.get(var).is_none()) {
            warnings.push(format!("runner {id}: {var} is not set"));
        }
        let effort = asked.effort.filter(|e| self.takes_effort(id, kind, place, *e, warnings));
        Some(Resolution { runner: id.clone(), kind: kind.to_string(), place, model, model_from, effort })
    }

    /// Whether a target takes the route's effort; a warning when it does not.
    fn takes_effort(
        &self,
        id: &InstanceId,
        kind: &str,
        place: Place,
        effort: Effort,
        warnings: &mut Vec<String>,
    ) -> bool {
        let why = match place {
            Place::Chat => return true,
            Place::Driver if self.registry.get(kind).is_none_or(|d| d.info().effort) => return true,
            Place::Driver => format!("a {kind} runner takes none"),
            Place::Host { .. } => "the calling session keeps its own".to_string(),
        };
        warnings.push(format!("alias {}: effort {} is not used on runner {id}: {why}", self.alias, effort.as_str()));
        false
    }

    /// Where a target runs, as the explain view says it.
    fn runs_on(&self, t: &Resolution) -> String {
        match t.place {
            Place::Driver => t.kind.clone(),
            Place::Host { dispatch } => {
                let host = self.layers.runners.get(&t.runner).and_then(|r| r.host()).unwrap_or_default();
                format!("{host} session, {}", dispatch.as_str())
            }
            Place::Chat => format!("{}, chat", t.kind),
        }
    }
}

/// Checks on every runner, used or not.
fn check_runners(layers: &Layers, kinds: &[String], problems: &mut Vec<Problem>) {
    for (id, r) in &layers.runners {
        let Some(kind) = r.kind() else {
            problems.push(Problem::NoKind { runner: id.clone(), known: kinds.join(", ") });
            continue;
        };
        if kind == HOST {
            if r.host.is_none() {
                problems.push(Problem::HostMissing { runner: id.clone() });
            }
        } else {
            if let Some(h) = &r.host {
                problems.push(Problem::HostKeyOnOther { runner: id.clone(), key: "host", layer: h.layer.clone() });
            }
            if let Some(d) = &r.dispatch {
                problems.push(Problem::HostKeyOnOther { runner: id.clone(), key: "dispatch", layer: d.layer.clone() });
            }
        }
        if kind == API && r.text("key_env").is_none() {
            problems.push(Problem::NoKeyEnv { runner: id.clone() });
        }
    }
}

/// Drop repeats, keeping the first of each.
fn dedup<T: PartialEq + Clone>(items: &mut Vec<T>) {
    let mut seen: Vec<T> = Vec::new();
    items.retain(|i| {
        if seen.contains(i) {
            false
        } else {
            seen.push(i.clone());
            true
        }
    });
}
