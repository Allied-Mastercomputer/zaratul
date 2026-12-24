//! One change written into the text of a configuration file: only the keys it names change, and the rest of the file
//! keeps its comments, order and spacing. The harness reads and saves the file, and resolves the merged layers with the
//! new text before it saves.

use am_backend_proto::{Alias, InstanceId, Settings};
use serde::Deserialize;
use serde_json::Value as Json;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::layers::SECRET_KEYS;
use crate::section::{RouteTable, Section, TargetRow, TargetTable};

const RUNNERS: &str = "runners";
const PROFILES: &str = "profiles";
const ROUTING: &str = "routing";

/// One change to the routing section of one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Set keys of a runner, adding the runner when the file has none. A `null` takes the key out of the file; keys
    /// not named stay. `models` is an object of alias to model, changed alias by alias in the same way.
    SetRunner {
        /// The runner.
        id: InstanceId,
        /// The keys as the file writes them (`kind`, `models`, `max_concurrent`, the driver's settings).
        keys: Settings,
    },
    /// Take a runner out of the file.
    RemoveRunner {
        /// The runner.
        id: InstanceId,
    },
    /// Set where an alias goes in a profile, adding the profile when the file has none.
    SetRoute {
        /// The profile.
        profile: String,
        /// The alias.
        alias: Alias,
        /// The whole route.
        route: RouteTable,
    },
    /// Take an alias out of a profile of the file.
    RemoveRoute {
        /// The profile.
        profile: String,
        /// The alias.
        alias: Alias,
    },
    /// Take a profile out of the file.
    RemoveProfile {
        /// The profile.
        profile: String,
    },
    /// Set the profile a run uses when nothing else picks one; `None` takes the key out of the file.
    UseProfile {
        /// The profile.
        profile: Option<String>,
    },
}

/// Why a change was not written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The file is not TOML.
    #[error("the file is not valid TOML: {0}")]
    Parse(String),
    /// What the change removes is not in this file.
    #[error("{0} is not set in this file")]
    NotSet(String),
    /// A part of the file is not the table it should be.
    #[error("{0} is not a table in this file")]
    NotTable(String),
    /// The change writes a key into a file.
    #[error("runners.{runner}.{key}: a key is never written in a file; set key_env to the variable that holds it")]
    Secret {
        /// The runner.
        runner: InstanceId,
        /// The key.
        key: String,
    },
    /// A value has no form in the file.
    #[error("{0}: this value cannot be written")]
    Value(String),
    /// The changed file would not hold a routing section.
    #[error("the change leaves a routing section that cannot be read: {0}")]
    Section(String),
}

/// `text` with `change` made.
///
/// # Errors
/// The text is not TOML, the change removes what the file does not hold, writes a key, or leaves a section no harness
/// could read.
pub fn apply(text: &str, change: &Change) -> Result<String, EditError> {
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| EditError::Parse(e.to_string()))?;
    let root: &mut dyn TableLike = doc.as_table_mut();
    match change {
        Change::SetRunner { id, keys } => set_runner(root, id, keys)?,
        Change::RemoveRunner { id } => remove(root, &[RUNNERS, id.as_str()])?,
        Change::SetRoute { profile, alias, route } => {
            let table = open(open(root, PROFILES, PROFILES, true)?, profile, &format!("{PROFILES}.{profile}"), false)?;
            set_route(table, alias.as_str(), route);
        }
        Change::RemoveRoute { profile, alias } => remove(root, &[PROFILES, profile, alias.as_str()])?,
        Change::RemoveProfile { profile } => remove(root, &[PROFILES, profile])?,
        Change::UseProfile { profile: Some(profile) } => {
            put(open(root, ROUTING, ROUTING, false)?, "profile", profile.as_str().into());
        }
        Change::UseProfile { profile: None } => remove(root, &[ROUTING, "profile"])?,
    }
    let text = doc.to_string();
    read_section(&text)?;
    Ok(text)
}

/// The routing section of a file's text; every other key of the file is left alone.
///
/// # Errors
/// The text is not TOML, or its routing keys are not the section's.
pub fn read_section(text: &str) -> Result<Section, EditError> {
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| EditError::Parse(e.to_string()))?;
    doc.as_table_mut().retain(|key, _| [RUNNERS, PROFILES, ROUTING].contains(&key));
    Section::deserialize(toml_edit::de::Deserializer::from(doc)).map_err(|e| EditError::Section(e.to_string()))
}

/// The table `key` of `table` (named `path` in an error), added when missing; `implicit` leaves its own header out.
fn open<'t>(
    table: &'t mut dyn TableLike,
    key: &str,
    path: &str,
    implicit: bool,
) -> Result<&'t mut dyn TableLike, EditError> {
    let item = table.entry(key).or_insert_with(|| {
        let mut new = Table::new();
        new.set_implicit(implicit);
        Item::Table(new)
    });
    item.as_table_like_mut().ok_or_else(|| EditError::NotTable(path.to_string()))
}

/// Set `key` to `value`, keeping the spacing and the comment after a value that was there.
fn put(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(old) = table.get(key).and_then(Item::as_value) {
        *value.decor_mut() = old.decor().clone();
    }
    match table.get_mut(key) {
        Some(item) => *item = Item::Value(value),
        None => {
            table.insert(key, Item::Value(value));
        }
    }
}

/// Take the entry at `path` out, and every table above it that it leaves empty.
fn remove(table: &mut dyn TableLike, path: &[&str]) -> Result<(), EditError> {
    fn walk(table: &mut dyn TableLike, path: &[&str]) -> bool {
        let Some((key, rest)) = path.split_first() else { return false };
        if rest.is_empty() {
            return table.remove(key).is_some();
        }
        let Some(inner) = table.get_mut(key).and_then(Item::as_table_like_mut) else { return false };
        let found = walk(inner, rest);
        if found && inner.is_empty() {
            table.remove(key);
        }
        found
    }
    if walk(table, path) {
        Ok(())
    } else {
        Err(EditError::NotSet(path.join(".")))
    }
}

fn set_runner(root: &mut dyn TableLike, id: &InstanceId, keys: &Settings) -> Result<(), EditError> {
    if let Some(key) = keys.iter().find(|(k, v)| SECRET_KEYS.contains(&k.as_str()) && !v.is_null()).map(|(k, _)| k) {
        return Err(EditError::Secret { runner: id.clone(), key: key.clone() });
    }
    let path = format!("{RUNNERS}.{id}");
    let table = open(open(root, RUNNERS, RUNNERS, true)?, id.as_str(), &path, false)?;
    for (key, value) in keys {
        match value {
            Json::Null => {
                table.remove(key);
            }
            Json::Object(entries) => {
                if !table.contains_key(key) {
                    table.insert(key, Item::Value(Value::InlineTable(InlineTable::new())));
                }
                let inner = open(table, key, &format!("{path}.{key}"), false)?;
                for (name, v) in entries {
                    if v.is_null() {
                        inner.remove(name);
                    } else {
                        put(inner, name, toml(v, &format!("{path}.{key}.{name}"))?);
                    }
                }
                if inner.is_empty() {
                    table.remove(key);
                }
            }
            v => put(table, key, toml(v, &format!("{path}.{key}"))?),
        }
    }
    if table.is_empty() {
        return remove(root, &[RUNNERS, id.as_str()]);
    }
    Ok(())
}

/// Write a route: into the table the file has, else as a runner's name alone when that says it all, else as a new table.
fn set_route(profile: &mut dyn TableLike, alias: &str, route: &RouteTable) {
    let fallback = route.fallback.iter().map(target).collect::<Array>();
    let mut keys = target_keys(&route.runner, route.model.as_deref(), route.effort);
    keys.push(("fallback", (!fallback.is_empty()).then(|| Value::Array(fallback))));
    if let Some(table) = profile.get_mut(alias).and_then(Item::as_table_like_mut) {
        for (key, value) in keys {
            match value {
                Some(value) => put(table, key, value),
                None => {
                    table.remove(key);
                }
            }
        }
        return;
    }
    let value = match keys.as_slice() {
        [(_, Some(runner)), rest @ ..] if rest.iter().all(|(_, v)| v.is_none()) => runner.clone(),
        _ => inline(keys),
    };
    put(profile, alias, value);
}

fn target_keys(
    runner: &InstanceId,
    model: Option<&str>,
    effort: Option<am_backend_proto::Effort>,
) -> Vec<(&'static str, Option<Value>)> {
    vec![
        ("runner", Some(runner.as_str().into())),
        ("model", model.map(Value::from)),
        ("effort", effort.map(|e| e.as_str().into())),
    ]
}

fn inline(keys: Vec<(&'static str, Option<Value>)>) -> Value {
    let table: InlineTable = keys.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
    Value::InlineTable(table)
}

fn target(row: &TargetRow) -> Value {
    match row {
        TargetRow::Runner(id) => id.as_str().into(),
        TargetRow::Table(TargetTable { runner, model: None, effort: None }) => runner.as_str().into(),
        TargetRow::Table(t) => inline(target_keys(&t.runner, t.model.as_deref(), t.effort)),
    }
}

/// A plain value or a list of them as the file writes it.
fn toml(value: &Json, path: &str) -> Result<Value, EditError> {
    let refused = || EditError::Value(path.to_string());
    Ok(match value {
        Json::String(s) => s.as_str().into(),
        Json::Bool(b) => (*b).into(),
        Json::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.into(),
            (None, Some(f)) => f.into(),
            _ => return Err(refused()),
        },
        Json::Array(items) => Value::Array(items.iter().map(|v| toml(v, path)).collect::<Result<Array, _>>()?),
        Json::Null | Json::Object(_) => return Err(refused()),
    })
}
