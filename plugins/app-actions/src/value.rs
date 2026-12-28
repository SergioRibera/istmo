//! Arguments and results between JSON and Rust.

use std::fmt;

use serde_json::{Map, Value};

use crate::{ActionError, ActionFile};

/// A type an action can take or return.
///
/// `#[derive(ActionValue)]` implements it for structs with named fields and
/// for enums without data, whose variants travel in `kebab-case`.
pub trait ActionValue: Sized {
    /// # Errors
    ///
    /// When `value` has another shape.
    fn from_json(value: &Value, files: &ActionFiles) -> Result<Self, InvalidValue>;

    /// Files leave `self` for `files`, and their name stays.
    fn into_json(self, files: &mut ActionFiles) -> Value;

    /// The value of an argument that was left out, if it may be.
    #[must_use]
    fn absent() -> Option<Self> {
        None
    }
}

/// The files that go with a JSON value, which only has their names.
#[derive(Debug, Default)]
pub struct ActionFiles(Vec<ActionFile>);

impl ActionFiles {
    /// The file called `name`.
    fn get(&self, name: &str) -> Option<&ActionFile> {
        self.0.iter().find(|file| file.name() == name)
    }

    /// In the order they were added.
    #[must_use]
    pub fn into_vec(self) -> Vec<ActionFile> {
        self.0
    }

    /// Adds a file.
    pub fn push(&mut self, file: ActionFile) {
        self.0.push(file);
    }

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<ActionFile>> for ActionFiles {
    fn from(files: Vec<ActionFile>) -> Self {
        Self(files)
    }
}

/// A value that does not fit its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidValue {
    /// Where, from the outside in: `items`, `2`, `name`.
    path: Vec<String>,
    problem: String,
}

impl InvalidValue {
    /// A problem of the value itself.
    #[must_use]
    pub fn new(problem: impl Into<String>) -> Self {
        Self {
            path: Vec::new(),
            problem: problem.into(),
        }
    }

    /// The same problem, seen from what holds the value at `place`.
    #[must_use]
    pub fn at(mut self, place: impl Into<String>) -> Self {
        self.path.insert(0, place.into());
        self
    }
}

impl fmt::Display for InvalidValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.problem)
        } else {
            write!(f, "“{}”: {}", self.path.join("."), self.problem)
        }
    }
}

impl std::error::Error for InvalidValue {}

impl From<InvalidValue> for ActionError {
    fn from(error: InvalidValue) -> Self {
        Self::InvalidArguments(error.to_string())
    }
}

/// Reads the fields of an object, for the derive.
#[derive(Debug)]
pub struct Fields<'a> {
    object: &'a Map<String, Value>,
    files: &'a ActionFiles,
}

impl<'a> Fields<'a> {
    /// # Errors
    ///
    /// When `value` is not an object or has a field out of `known`.
    pub fn new(
        value: &'a Value,
        files: &'a ActionFiles,
        known: &[&str],
    ) -> Result<Self, InvalidValue> {
        let object = value
            .as_object()
            .ok_or_else(|| InvalidValue::new("expected an object"))?;
        if let Some(other) = object.keys().find(|key| !known.contains(&key.as_str())) {
            return Err(InvalidValue::new("there is no such argument").at(other));
        }
        Ok(Self { object, files })
    }

    /// # Errors
    ///
    /// When the field is missing or has another type.
    pub fn take<T: ActionValue>(&self, name: &str) -> Result<T, InvalidValue> {
        self.object
            .get(name)
            .map_or_else(
                || T::absent().ok_or_else(|| InvalidValue::new("is required")),
                |value| T::from_json(value, self.files),
            )
            .map_err(|error| error.at(name))
    }
}

impl ActionValue for String {
    fn from_json(value: &Value, _files: &ActionFiles) -> Result<Self, InvalidValue> {
        value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| InvalidValue::new("expected a text"))
    }

    fn into_json(self, _files: &mut ActionFiles) -> Value {
        Value::String(self)
    }
}

impl ActionValue for bool {
    fn from_json(value: &Value, _files: &ActionFiles) -> Result<Self, InvalidValue> {
        value
            .as_bool()
            .ok_or_else(|| InvalidValue::new("expected true or false"))
    }

    fn into_json(self, _files: &mut ActionFiles) -> Value {
        Value::Bool(self)
    }
}

macro_rules! whole_numbers {
    ($($type:ty: $read:ident),+) => {$(
        impl ActionValue for $type {
            fn from_json(value: &Value, _files: &ActionFiles) -> Result<Self, InvalidValue> {
                value
                    .$read()
                    .and_then(|number| Self::try_from(number).ok())
                    .ok_or_else(|| {
                        InvalidValue::new(format!(
                            "expected a whole number from {} to {}",
                            Self::MIN,
                            Self::MAX
                        ))
                    })
            }

            fn into_json(self, _files: &mut ActionFiles) -> Value {
                Value::from(self)
            }
        }
    )+};
}

whole_numbers!(u8: as_u64, u16: as_u64, u32: as_u64, i8: as_i64, i16: as_i64, i32: as_i64, i64: as_i64);

impl ActionValue for f64 {
    fn from_json(value: &Value, _files: &ActionFiles) -> Result<Self, InvalidValue> {
        value
            .as_f64()
            .ok_or_else(|| InvalidValue::new("expected a number"))
    }

    fn into_json(self, _files: &mut ActionFiles) -> Value {
        Value::from(self)
    }
}

impl<T: ActionValue> ActionValue for Option<T> {
    fn from_json(value: &Value, files: &ActionFiles) -> Result<Self, InvalidValue> {
        if value.is_null() {
            return Ok(None);
        }
        T::from_json(value, files).map(Some)
    }

    fn into_json(self, files: &mut ActionFiles) -> Value {
        self.map_or(Value::Null, |value| value.into_json(files))
    }

    fn absent() -> Option<Self> {
        Some(None)
    }
}

impl<T: ActionValue> ActionValue for Vec<T> {
    fn from_json(value: &Value, files: &ActionFiles) -> Result<Self, InvalidValue> {
        value
            .as_array()
            .ok_or_else(|| InvalidValue::new("expected a list"))?
            .iter()
            .enumerate()
            .map(|(place, item)| {
                T::from_json(item, files).map_err(|error| error.at(place.to_string()))
            })
            .collect()
    }

    fn into_json(self, files: &mut ActionFiles) -> Value {
        Value::Array(self.into_iter().map(|item| item.into_json(files)).collect())
    }
}

impl ActionValue for ActionFile {
    fn from_json(value: &Value, files: &ActionFiles) -> Result<Self, InvalidValue> {
        let name = value
            .as_str()
            .ok_or_else(|| InvalidValue::new("expected the name of a file"))?;
        files
            .get(name)
            .ok_or_else(|| InvalidValue::new(format!("no file called “{name}” was given")))?
            .try_clone()
            .map_err(|error| InvalidValue::new(format!("the file cannot be used: {error}")))
    }

    fn into_json(self, files: &mut ActionFiles) -> Value {
        let name = Value::String(self.name().to_owned());
        files.push(self);
        name
    }
}
