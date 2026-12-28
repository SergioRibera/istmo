//! The actions of an app for launchers, scripts, assistants and AI agents,
//! with the person in control.
//!
//! An app declares them once:
//!
//! ```
//! use istmo_app_actions::{ActionContext, ActionError, ActionValue, app_actions};
//!
//! #[derive(ActionValue)]
//! pub struct ReadNote {
//!     /// The id that search returns.
//!     pub note: String,
//! }
//!
//! #[derive(ActionValue)]
//! pub struct NoteText {
//!     pub title: String,
//!     pub markdown: String,
//! }
//!
//! #[app_actions]
//! pub trait NoteActions {
//!     /// Returns the text of one note, as Markdown.
//!     #[action(title = "Read a note", title(es = "Leer una nota"), effect = "read")]
//!     async fn read_note(
//!         &self,
//!         input: ReadNote,
//!         context: ActionContext,
//!     ) -> Result<NoteText, ActionError>;
//! }
//!
//! struct Notes;
//!
//! impl NoteActions for Notes {
//!     async fn read_note(
//!         &self,
//!         input: ReadNote,
//!         _context: ActionContext,
//!     ) -> Result<NoteText, ActionError> {
//!         Err(ActionError::NotFound(format!("no note “{}”", input.note)))
//!     }
//! }
//!
//! let actions = NoteActionsSet(Notes);
//! # let _ = actions;
//! ```
//!
//! `istmo-build` reads the same source and writes the manifest of the
//! [App Actions](https://github.com/app-actions/app-actions) specification,
//! and the Android and Apple declarations, when `istmo.toml` has an
//! `[app.actions]` table.
//!
//! On a desktop, [`AppActions::serve`] offers them from the app with its
//! window, [`AppActions::serve_without_window`] from a process that ends by
//! itself, and [`Start`] from the command line.

// The macros name the crate as an app does.
extern crate self as istmo_app_actions;

mod access;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod cli;
#[cfg(target_os = "windows")]
#[expect(unsafe_code, reason = "the console of the parent is a system call")]
mod console;
mod context;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod endpoint;
mod error;
mod file;
#[cfg(target_os = "linux")]
mod linux;
mod manifest;
mod outcome;
mod saved;
mod service;
mod system;
mod value;

pub use access::{About, Access, Answer, Asker, BoxFuture, Grants, Offer, Question};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use cli::{Command, SERVE_ARGUMENT, Start};
pub use context::{ActionContext, Client};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use endpoint::{ServeError, Serving};
pub use error::ActionError;
pub use file::ActionFile;
pub use istmo_macros::{ActionValue, app_actions};
pub use manifest::{DynamicAction, Effect, ManifestError};
pub use outcome::{IntoOutcome, Outcome, Reply};
pub use serde_json;
pub use service::{ActionSet, AppActions, Arguments, Builder, DynamicActions};
pub use system::{SystemActions, SystemActionsClient, SystemActionsHost, SystemActionsTyped};
pub use value::{ActionFiles, ActionValue, Fields, InvalidValue};

/// The manifest `istmo-build` wrote for this app, as text.
#[macro_export]
macro_rules! manifest {
    () => {
        ::core::include_str!(::core::env!("ISTMO_APP_ACTIONS_MANIFEST"))
    };
}
