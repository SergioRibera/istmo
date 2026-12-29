//! The types of `io.github.app_actions`, from its specification.

use std::collections::HashMap;
use std::fs::File;
use std::os::fd::OwnedFd as StdFd;

use zbus::{Array, DBusError, Fd, OwnedVariant, Signature, Structure, Variant, proxy};

use crate::{ActionError, ActionFile, Outcome};

pub(super) const BROKER: &str = "io.github.app_actions.Broker";

/// The bus disconnects who sends more descriptors in a message.
pub(super) const MOST_FILES: usize = 16;

#[derive(Debug, DBusError)]
#[zbus(prefix = "io.github.app_actions.Error")]
pub(super) enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotFound(String),
    InvalidArguments(String),
    Denied(String),
    Cancelled(String),
    Failed(String),
}

impl Error {
    /// The broker does not implement that part of the specification. The name
    /// depends on its D-Bus library.
    pub(super) fn is_not_implemented(&self) -> bool {
        self.is_method_error("org.freedesktop.DBus.Error.UnknownInterface")
            || self.is_method_error("org.freedesktop.DBus.Error.UnknownMethod")
    }

    /// There is no broker, nor a way to start one.
    pub(super) fn is_no_broker(&self) -> bool {
        self.is_method_error("org.freedesktop.DBus.Error.ServiceUnknown")
            || self.is_method_error("org.freedesktop.DBus.Error.NameHasNoOwner")
    }

    fn is_method_error(&self, wanted: &str) -> bool {
        matches!(self, Self::ZBus(error)
            if istmo_bus::error_name(error).is_some_and(|name| name.as_str() == wanted))
    }
}

impl From<ActionError> for Error {
    fn from(error: ActionError) -> Self {
        match error {
            ActionError::NotFound(text) => Self::NotFound(text),
            ActionError::InvalidArguments(text) => Self::InvalidArguments(text),
            ActionError::Denied(text) => Self::Denied(text),
            ActionError::Cancelled(text) => Self::Cancelled(text),
            ActionError::Failed(text) => Self::Failed(text),
        }
    }
}

impl From<Error> for ActionError {
    fn from(error: Error) -> Self {
        match error {
            Error::NotFound(text) => Self::NotFound(text),
            Error::InvalidArguments(text) => Self::InvalidArguments(text),
            Error::Denied(text) => Self::Denied(text),
            Error::Cancelled(text) => Self::Cancelled(text),
            Error::Failed(text) => Self::Failed(text),
            Error::ZBus(error) => Self::Failed(error.to_string()),
        }
    }
}

/// A dictionary of the specification, as it comes.
pub(super) type Received = HashMap<String, OwnedVariant>;
/// And as it goes.
pub(super) type Sent = HashMap<&'static str, Variant<'static>>;

/// The entry `key`, or nothing when it is not there or has another type:
/// the specification says to ignore what is not known.
pub(super) fn entry<T: TryFrom<OwnedVariant>>(all: &mut Received, key: &str) -> Option<T> {
    all.remove(key)?.try_into().ok()
}

pub(super) fn reply(outcome: Outcome) -> Result<Sent, Error> {
    let mut files = outcome.files;
    let left_out = files.len().saturating_sub(MOST_FILES);
    files.truncate(MOST_FILES);
    let mut text = outcome.text;
    if left_out > 0 {
        let notice = format!("{left_out} more files did not fit in the answer.");
        text = Some(text.map_or_else(|| notice.clone(), |text| format!("{text}\n{notice}")));
    }
    let mut reply = Sent::new();
    if let Some(text) = text {
        reply.insert("text", text.into());
    }
    if let Some(data) = outcome.data {
        reply.insert("data", data.to_string().into());
    }
    if !files.is_empty() {
        reply.insert("files", passed(files)?);
    }
    Ok(reply)
}

pub(super) fn outcome(mut reply: Received) -> Outcome {
    Outcome {
        text: entry(&mut reply, "text"),
        data: entry::<String>(&mut reply, "data").and_then(|data| serde_json::from_str(&data).ok()),
        files: received(&mut reply),
    }
}

/// Name, media type and descriptor open for reading.
type PassedFile = (String, String, Fd<'static>);

/// The entry `files`.
pub(super) fn passed(files: Vec<ActionFile>) -> zbus::Result<Variant<'static>> {
    let signature = Signature::try_from("(ssh)")?;
    let mut passed = Array::new(&signature);
    for file in files {
        let (name, media_type) = (file.name().to_owned(), file.media_type().to_owned());
        let file: PassedFile = (name, media_type, StdFd::from(file.into_file()).into());
        passed.append(Structure::from(file).into())?;
    }
    Ok(passed.into())
}

pub(super) fn received(all: &mut Received) -> Vec<ActionFile> {
    entry::<Vec<Structure<'static>>>(all, "files")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|file| {
            let (name, media_type, file) = PassedFile::try_from(file).ok()?;
            let file = File::from(StdFd::try_from(file).ok()?);
            Some(ActionFile::new(name, media_type, file))
        })
        .collect()
}

#[proxy(
    interface = "io.github.app_actions.Broker1",
    default_service = "io.github.app_actions.Broker",
    default_path = "/io/github/app_actions/Broker"
)]
pub(super) trait Broker1 {
    fn invoke(
        &self,
        invocation: &str,
        app: &str,
        action: &str,
        arguments: &str,
        options: Sent,
    ) -> Result<Received, Error>;
}

/// Which part of the app a client may use. A broker may not serve it.
#[proxy(
    interface = "io.github.app_actions.Access1",
    default_service = "io.github.app_actions.Broker",
    default_path = "/io/github/app_actions/Broker"
)]
pub(super) trait Access1 {
    fn request_access(
        &self,
        invocation: &str,
        offers: &[(&str, &str, &str)],
        options: Sent,
    ) -> Result<Vec<String>, Error>;
    fn list_access(&self, invocation: &str) -> Result<Vec<(String, String)>, Error>;
    fn add_access(&self, invocation: &str, created: &[(&str, &str)]) -> Result<(), Error>;
}
