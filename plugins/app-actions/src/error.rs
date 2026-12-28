use std::fmt;

/// Why an action did not end well. The text is for the client: a person or a
/// program, which may show it or act on it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ActionError {
    /// What the arguments name does not exist, or the client may not know
    /// that it does.
    NotFound(String),
    /// The arguments do not fit the action.
    InvalidArguments(String),
    /// The person did not allow it.
    Denied(String),
    /// The client or the person stopped it.
    Cancelled(String),
    /// Anything else.
    Failed(String),
}

impl ActionError {
    /// The refusal of a person, without saying what was refused.
    #[must_use]
    pub fn not_allowed() -> Self {
        Self::Denied("the person did not allow it".to_owned())
    }

    /// The name used on every transport.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "NotFound",
            Self::InvalidArguments(_) => "InvalidArguments",
            Self::Denied(_) => "Denied",
            Self::Cancelled(_) => "Cancelled",
            Self::Failed(_) => "Failed",
        }
    }

    /// The text for the client.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(text)
            | Self::InvalidArguments(text)
            | Self::Denied(text)
            | Self::Cancelled(text)
            | Self::Failed(text) => text,
        }
    }

    /// The error a transport carried as a name and a text. An unknown name
    /// is a failure.
    #[must_use]
    pub fn from_parts(kind: &str, message: String) -> Self {
        match kind {
            "NotFound" => Self::NotFound(message),
            "InvalidArguments" => Self::InvalidArguments(message),
            "Denied" => Self::Denied(message),
            "Cancelled" => Self::Cancelled(message),
            _ => Self::Failed(message),
        }
    }
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ActionError {}
