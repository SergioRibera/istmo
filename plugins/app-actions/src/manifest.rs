//! The list of actions, as the App Actions specification writes it.

use std::fmt;

use serde_json::{Map, Value, json};

/// What an action may do to what the person has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Changes nothing.
    Read,
    /// Can be undone, or only adds.
    Change,
    /// May lose something, or cannot be undone. The person is asked first.
    Destroy,
}

impl Effect {
    /// The name in the manifest.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Change => "change",
            Self::Destroy => "destroy",
        }
    }

    fn parse(text: Option<&str>) -> Self {
        match text {
            Some("read") => Self::Read,
            Some("change") => Self::Change,
            _ => Self::Destroy,
        }
    }
}

/// An action known only while the app runs, such as one of a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicAction {
    /// `[a-z][a-z0-9-]{0,39}`. One that the app declares wins over it.
    pub id: String,
    /// Shown to people.
    pub title: String,
    /// What it does, in English.
    pub description: String,
    /// What it may do.
    pub effect: Effect,
    /// JSON Schema of the arguments, of type `object`.
    pub input: Value,
}

/// The manifest is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError(String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the manifest of the actions is not valid: {}", self.0)
    }
}

impl std::error::Error for ManifestError {}

/// The manifest `istmo-build` wrote for the app.
#[derive(Debug, Clone)]
pub(crate) struct Manifest(Map<String, Value>);

impl Manifest {
    pub(crate) fn parse(text: &str) -> Result<Self, ManifestError> {
        match serde_json::from_str(text) {
            Ok(Value::Object(manifest)) if manifest.get("actions").is_some_and(Value::is_array) => {
                Ok(Self(manifest))
            }
            Ok(_) => Err(ManifestError("it has no list of actions".to_owned())),
            Err(error) => Err(ManifestError(error.to_string())),
        }
    }

    pub(crate) fn actions(&self) -> impl Iterator<Item = &Value> {
        self.0
            .get("actions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }

    pub(crate) fn action(&self, id: &str) -> Option<&Value> {
        self.actions().find(|action| action["id"] == id)
    }

    /// These actions and those of `more` with a valid id of their own.
    pub(crate) fn with(&self, more: Vec<DynamicAction>) -> Self {
        let mut manifest = self.clone();
        for action in more {
            if !is_valid_id(&action.id)
                || action.input["type"] != "object"
                || manifest.action(&action.id).is_some()
            {
                tracing::warn!(id = action.id, "an action of a plugin was left out");
                continue;
            }
            if let Some(Value::Array(actions)) = manifest.0.get_mut("actions") {
                actions.push(json!({
                    "id": action.id,
                    "title": action.title,
                    "description": action.description,
                    "effect": action.effect.as_str(),
                    "input": action.input,
                }));
            }
        }
        manifest
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) fn to_json(&self) -> Value {
        Value::Object(self.0.clone())
    }
}

pub(crate) fn effect_of(action: &Value) -> Effect {
    Effect::parse(action["effect"].as_str())
}

fn is_valid_id(id: &str) -> bool {
    id.len() <= 40
        && id.starts_with(|first: char| first.is_ascii_lowercase())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dynamic(id: &str) -> DynamicAction {
        DynamicAction {
            id: id.to_owned(),
            title: "Tidy".to_owned(),
            description: "Tidies.".to_owned(),
            effect: Effect::Read,
            input: json!({"type": "object"}),
        }
    }

    #[test]
    fn what_the_app_declares_wins_over_what_a_plugin_adds() {
        let text = r#"{"version": 0, "actions": [{"id": "erase", "effect": "destroy"}]}"#;
        let manifest = Manifest::parse(text).unwrap();
        let all = manifest.with(vec![dynamic("erase"), dynamic("Bad Id"), dynamic("tidy")]);
        assert_eq!(all.actions().count(), 2);
        assert_eq!(effect_of(all.action("erase").unwrap()), Effect::Destroy);
        assert_eq!(effect_of(all.action("tidy").unwrap()), Effect::Read);
    }

    #[test]
    fn an_unknown_effect_counts_as_the_worst() {
        assert_eq!(effect_of(&json!({"effect": "harmless"})), Effect::Destroy);
        assert_eq!(effect_of(&json!({})), Effect::Destroy);
    }
}
