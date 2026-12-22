//! `istmo.toml` values that may come from the build environment.
//!
//! A key that accepts an [`EnvValue`] takes either a literal string or a
//! table naming an environment variable read when the build script
//! runs, with an optional fallback:
//!
//! ```toml
//! host = "links.example.com"
//! host = { env = "MYAPP_LINK_HOST", default = "links.example.com" }
//! ```
//!
//! An unset or empty variable takes the default; without a default the
//! build fails. Every variable read is tracked with
//! `cargo:rerun-if-env-changed`, so changing it rebuilds the app.

use toml_edit::{Item, TableLike, Value};

use crate::manifest::ManifestError;

const ENV_KEYS: &[&str] = &["env", "default"];

/// Looks an environment variable up; `None` for unset (or empty).
pub trait EnvLookup {
    fn var(&mut self, name: &str) -> Option<String>;
}

impl<F: FnMut(&str) -> Option<String>> EnvLookup for F {
    fn var(&mut self, name: &str) -> Option<String> {
        self(name)
    }
}

/// The build script's own environment, tracked for reruns.
#[derive(Debug, Default, Clone, Copy)]
pub struct BuildEnv;

impl EnvLookup for BuildEnv {
    fn var(&mut self, name: &str) -> Option<String> {
        crate::directive::rerun_if_env_changed(name);
        std::env::var(name).ok().filter(|value| !value.is_empty())
    }
}

/// A string written in `istmo.toml` or read from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvValue {
    Literal(String),
    Env {
        var: String,
        default: Option<String>,
    },
}

impl EnvValue {
    /// Parse `key`: a string, or `{ env = "VAR", default = "…" }`.
    pub fn parse(item: &Item, key: &str) -> Result<Self, ManifestError> {
        if let Some(value) = item.as_str() {
            return Ok(Self::Literal(value.to_owned()));
        }
        let table = item.as_table_like().ok_or_else(|| mismatch(key))?;
        let (var, default) = parse_env_table(table, key)?;
        Ok(Self::Env { var, default })
    }

    /// The value, reading the variable through `env` when it names one.
    pub fn resolve(&self, key: &str, env: &mut dyn EnvLookup) -> Result<String, ManifestError> {
        match self {
            Self::Literal(value) => Ok(value.clone()),
            Self::Env { var, default } => {
                env.var(var)
                    .or_else(|| default.clone())
                    .ok_or_else(|| ManifestError::EnvUnset {
                        key: key.to_owned(),
                        var: var.clone(),
                    })
            }
        }
    }
}

/// A list written as a TOML array of strings, or read from one variable
/// holding comma- or whitespace-separated items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvList {
    Literal(Vec<String>),
    Env {
        var: String,
        default: Option<String>,
    },
}

impl EnvList {
    /// Parse `key`: an array of strings, or `{ env = "VAR", default = "a, b" }`.
    pub fn parse(item: &Item, key: &str) -> Result<Self, ManifestError> {
        if let Some(array) = item.as_array() {
            return array
                .iter()
                .map(|value| match value {
                    Value::String(s) => Ok(s.value().clone()),
                    _ => Err(ManifestError::TypeMismatch {
                        key: key.to_owned(),
                        expected: "array of strings",
                    }),
                })
                .collect::<Result<_, _>>()
                .map(Self::Literal);
        }
        let table = item
            .as_table_like()
            .ok_or_else(|| ManifestError::TypeMismatch {
                key: key.to_owned(),
                expected: "array of strings, or a table `{ env = \"VAR\", default = \"…\" }`",
            })?;
        let (var, default) = parse_env_table(table, key)?;
        Ok(Self::Env { var, default })
    }

    /// The items, reading the variable through `env` when it names one.
    /// An unset variable without a default is an empty list.
    pub fn resolve(&self, env: &mut dyn EnvLookup) -> Vec<String> {
        match self {
            Self::Literal(items) => items.clone(),
            Self::Env { var, default } => env
                .var(var)
                .or_else(|| default.clone())
                .map(|raw| {
                    raw.split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|item| !item.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

fn parse_env_table(
    table: &dyn TableLike,
    key: &str,
) -> Result<(String, Option<String>), ManifestError> {
    for (name, _) in table.iter() {
        if !ENV_KEYS.contains(&name) {
            return Err(ManifestError::UnknownKey {
                key: format!("{key}.{name}"),
            });
        }
    }
    let var = table
        .get("env")
        .and_then(Item::as_str)
        .filter(|var| is_env_name(var))
        .ok_or_else(|| ManifestError::InvalidValue {
            key: format!("{key}.env"),
            value: table
                .get("env")
                .map_or("<missing>", |item| {
                    item.as_str().unwrap_or("<not a string>")
                })
                .to_owned(),
            expected: "an environment variable name (`[A-Za-z_][A-Za-z0-9_]*`)",
        })?;
    let default = table
        .get("default")
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| ManifestError::TypeMismatch {
                    key: format!("{key}.default"),
                    expected: "string",
                })
        })
        .transpose()?;
    Ok((var.to_owned(), default))
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn mismatch(key: &str) -> ManifestError {
    ManifestError::TypeMismatch {
        key: key.to_owned(),
        expected: "string, or a table `{ env = \"VAR\", default = \"…\" }`",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use toml_edit::DocumentMut;

    use super::*;

    fn item(source: &str) -> Item {
        let doc: DocumentMut = format!("v = {source}").parse().unwrap();
        doc["v"].clone()
    }

    fn env(pairs: &[(&str, &str)]) -> impl FnMut(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    #[test]
    fn literal_and_env_values_resolve() {
        let literal = EnvValue::parse(&item("\"a.example\""), "v").unwrap();
        assert_eq!(literal.resolve("v", &mut env(&[])).unwrap(), "a.example");
        let from_env = EnvValue::parse(&item("{ env = \"HOST\", default = \"d\" }"), "v").unwrap();
        assert_eq!(
            from_env
                .resolve("v", &mut env(&[("HOST", "b.example")]))
                .unwrap(),
            "b.example"
        );
        assert_eq!(from_env.resolve("v", &mut env(&[])).unwrap(), "d");
        let required = EnvValue::parse(&item("{ env = \"HOST\" }"), "v").unwrap();
        assert!(matches!(
            required.resolve("v", &mut env(&[])),
            Err(ManifestError::EnvUnset { .. })
        ));
    }

    #[test]
    fn malformed_tables_are_refused() {
        assert!(EnvValue::parse(&item("{ env = \"1X\" }"), "v").is_err());
        assert!(EnvValue::parse(&item("{ env = \"X\", fallback = \"y\" }"), "v").is_err());
        assert!(EnvValue::parse(&item("3"), "v").is_err());
    }

    #[test]
    fn lists_split_the_variable() {
        let list = EnvList::parse(&item("{ env = \"FP\" }"), "v").unwrap();
        assert_eq!(
            list.resolve(&mut env(&[("FP", "a, b\nc")])),
            ["a", "b", "c"]
        );
        assert_eq!(list.resolve(&mut env(&[])), Vec::<String>::new());
        let literal = EnvList::parse(&item("[\"x\", \"y\"]"), "v").unwrap();
        assert_eq!(literal.resolve(&mut env(&[])), ["x", "y"]);
    }
}
