use serde_json::Value;

use crate::{ActionFile, ActionFiles, ActionValue};

/// What an action gives back, ready for any transport.
#[derive(Debug, Default)]
pub struct Outcome {
    /// The result in words.
    pub text: Option<String>,
    /// The result as a JSON object.
    pub data: Option<Value>,
    /// The files it returns.
    pub files: Vec<ActionFile>,
}

/// A result with words or files next to its data.
#[derive(Debug, Default)]
pub struct Reply<T> {
    /// The result in words.
    pub text: Option<String>,
    /// The typed result.
    pub data: T,
    /// Files that `data` does not name.
    pub files: Vec<ActionFile>,
}

impl<T> Reply<T> {
    /// Adds the result in words.
    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Adds a file.
    #[must_use]
    pub fn with_file(mut self, file: ActionFile) -> Self {
        self.files.push(file);
        self
    }
}

impl<T> From<T> for Reply<T> {
    fn from(data: T) -> Self {
        Self {
            text: None,
            data,
            files: Vec::new(),
        }
    }
}

/// A return type of an action: `()`, a text, an [`ActionValue`] struct or a
/// [`Reply`] of one.
pub trait IntoOutcome {
    /// The result as every transport carries it.
    fn into_outcome(self) -> Outcome;
}

impl IntoOutcome for Outcome {
    fn into_outcome(self) -> Outcome {
        self
    }
}

impl IntoOutcome for () {
    fn into_outcome(self) -> Outcome {
        Outcome::default()
    }
}

impl IntoOutcome for String {
    fn into_outcome(self) -> Outcome {
        Outcome {
            text: Some(self),
            ..Outcome::default()
        }
    }
}

impl<T: ActionValue> IntoOutcome for Reply<T> {
    fn into_outcome(self) -> Outcome {
        let mut files = ActionFiles::from(self.files);
        let data = self.data.into_json(&mut files);
        Outcome {
            text: self.text,
            data: Some(data),
            files: files.into_vec(),
        }
    }
}
