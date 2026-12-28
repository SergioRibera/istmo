//! `<app> actions …`: the actions from a terminal or a script.
//!
//! On Linux with a broker the command is one more client of it. Otherwise it
//! calls the process that has the data of the app, or runs the action itself
//! when there is none. It never asks on the terminal: a program that runs the
//! command could answer its own question.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use istmo_plugins::{EndpointClaim, EndpointError};
use serde_json::{Value, json};

use crate::endpoint::{RunRequest, ServeError, answer, endpoint, parsed, serve};
use crate::{ActionError, AppActions, saved};

/// First argument of the command line.
const COMMAND: &str = "actions";

/// The argument with which the app serves its actions without a window. The
/// D-Bus service file has it.
pub const SERVE_ARGUMENT: &str = "--actions";

const USAGE: &str = "\
Usage:
  actions list                    the actions of this app
  actions describe ACTION         one of them, with the schema of its arguments
  actions run ACTION [ARGUMENTS]  ARGUMENTS is a JSON object; - reads it from stdin

Options of run:
  --file NAME=PATH   passes a file; an argument names it as NAME
  --save FOLDER      where the files it returns go
  --client NAME      who runs it, shown when the person is asked";

/// What the arguments of the program ask for.
#[derive(Debug)]
pub enum Start {
    /// To open the window, or anything else the app does.
    App,
    /// To serve the actions without a window.
    Serve,
    /// To run a command, print and end.
    Command(Command),
}

/// A command about the actions.
#[derive(Debug)]
pub struct Command(Result<Task, String>);

#[derive(Debug)]
enum Task {
    List,
    Describe(String),
    Run(RunRequest),
    Help,
}

impl Start {
    /// Reads the arguments of the program, its name included.
    #[must_use]
    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Self {
        let mut args: VecDeque<OsString> = args.into_iter().skip(1).collect();
        match args.pop_front() {
            Some(first) if first == COMMAND => Self::Command(Command(Task::parse(args))),
            Some(first) if first == SERVE_ARGUMENT => Self::Serve,
            _ => Self::App,
        }
    }
}

impl Task {
    fn parse(args: VecDeque<OsString>) -> Result<Self, String> {
        let mut args: VecDeque<String> = args
            .into_iter()
            .map(|arg| {
                arg.into_string()
                    .map_err(|arg| format!("{} is not text", arg.display()))
            })
            .collect::<Result<_, _>>()?;
        let task = args.pop_front();
        let mut action = || args.pop_front().ok_or("ACTION is missing");
        match task.as_deref() {
            None | Some("help" | "--help" | "-h") => Ok(Self::Help),
            Some("list") => Ok(Self::List),
            Some("describe") => Ok(Self::Describe(action()?)),
            Some("run") => {
                let action = action()?;
                Self::parse_run(action, args)
            }
            Some(other) => Err(format!("there is no command “{other}”")),
        }
    }

    fn parse_run(action: String, mut args: VecDeque<String>) -> Result<Self, String> {
        let mut request = RunRequest {
            action,
            arguments: Value::Null,
            client: "Command line".to_owned(),
            files: Vec::new(),
            folder: saved::default_folder(),
        };
        while let Some(arg) = args.pop_front() {
            let mut value = || {
                args.pop_front()
                    .ok_or_else(|| format!("{arg} needs a value"))
            };
            match arg.as_str() {
                "--file" => {
                    let value = value()?;
                    let (name, path) = value.split_once('=').ok_or("--file takes NAME=PATH")?;
                    request.files.push((name.to_owned(), absolute(path)?));
                }
                "--save" => request.folder = absolute(&value()?)?,
                "--client" => request.client = value()?,
                "-" => {
                    let mut text = String::new();
                    io::stdin()
                        .read_to_string(&mut text)
                        .map_err(|error| format!("stdin: {error}"))?;
                    request.arguments = object(&text)?;
                }
                option if option.starts_with("--") => {
                    return Err(format!("there is no option {option}"));
                }
                text => request.arguments = object(text)?,
            }
        }
        Ok(Self::Run(request))
    }
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|error| format!("{path}: {error}"))
}

fn object(text: &str) -> Result<Value, String> {
    match serde_json::from_str(text) {
        Ok(object @ Value::Object(_)) => Ok(object),
        Ok(_) => Err("ARGUMENTS is not a JSON object".to_owned()),
        Err(error) => Err(format!("ARGUMENTS: {error}")),
    }
}

impl Command {
    /// Runs the command. `open` makes the actions of the app, with its data
    /// ready, and is called only when no other process has them; `close`
    /// saves what they left before the process ends.
    pub fn run<E: std::fmt::Display>(
        self,
        app_id: &str,
        open: impl FnOnce() -> Result<AppActions, E>,
        close: impl FnOnce(),
    ) -> ExitCode {
        #[cfg(target_os = "windows")]
        crate::console::attach();
        let task = match self.0 {
            Ok(Task::Help) => return print(USAGE),
            Ok(task) => task,
            Err(problem) => {
                complain(&format!("{problem}\n\n{USAGE}"));
                return ExitCode::from(2);
            }
        };
        saved::remove_old(&saved::default_folder());
        match task.run(app_id, open, close) {
            Ok(value) => print(&format!("{value:#}")),
            Err(error) => {
                complain(&format!("{}: {}", error.kind(), error.message()));
                ExitCode::FAILURE
            }
        }
    }
}

impl Task {
    fn run<E: std::fmt::Display>(
        self,
        app_id: &str,
        open: impl FnOnce() -> Result<AppActions, E>,
        close: impl FnOnce(),
    ) -> Result<Value, ActionError> {
        #[cfg(target_os = "linux")]
        if let Self::Run(request) = &self
            && let Some(outcome) = crate::linux::run_through_broker(app_id, request)
        {
            return crate::endpoint::printed(outcome?, &request.folder);
        }
        let request = match &self {
            Self::Run(request) => request.to_json(),
            Self::List | Self::Describe(_) | Self::Help => json!({"do": "list"}),
        };
        let endpoint = endpoint(app_id).map_err(|error| cannot_reach(&error))?;
        let reply = match endpoint
            .claim()
            .map_err(|error| cannot_reach(&ServeError::from(error)))?
        {
            EndpointClaim::Taken => {
                let reply = endpoint
                    .request(request.to_string().as_bytes())
                    .map_err(|error| match error {
                        EndpointError::TooLarge { .. } => ActionError::Failed(
                            "the arguments or the result are too long; use files".to_owned(),
                        ),
                        error => cannot_reach(&ServeError::from(error)),
                    })?;
                parsed(&reply)
            }
            EndpointClaim::Owner(owned) => {
                let actions = open().map_err(|error| ActionError::Failed(error.to_string()))?;
                // Others may call meanwhile, or a window want the place.
                let server = serve(owned, Arc::clone(&actions.0), false)
                    .map_err(|error| cannot_reach(&ServeError::from(error)))?;
                let reply = pollster::block_on(answer(&actions.0, &request));
                actions.0.work.wait(Duration::ZERO, || false);
                close();
                drop(server);
                reply
            }
        };
        if let Some(error) = reply.get("error") {
            let text = |key: &str| error[key].as_str().unwrap_or_default();
            return Err(ActionError::from_parts(
                text("kind"),
                text("message").to_owned(),
            ));
        }
        match self {
            Self::Run(_) => Ok(reply),
            Self::Describe(action) => reply["actions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|found| found["id"] == *action)
                .cloned()
                .ok_or_else(|| ActionError::NotFound(format!("there is no action “{action}”"))),
            Self::List | Self::Help => Ok(summary(&reply)),
        }
    }
}

/// What a list needs: the rest is one `describe` away.
fn summary(manifest: &Value) -> Value {
    manifest["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|action| {
            json!({
                "id": action["id"],
                "title": action["title"],
                "effect": action["effect"].as_str().unwrap_or("destroy"),
            })
        })
        .collect()
}

fn cannot_reach(error: &ServeError) -> ActionError {
    ActionError::Failed(format!("the app cannot be reached: {error}"))
}

/// A closed pipe is not a failure of the action.
fn print(text: &str) -> ExitCode {
    let mut out = io::stdout().lock();
    let _written = writeln!(out, "{text}").and_then(|()| out.flush());
    ExitCode::SUCCESS
}

fn complain(text: &str) {
    let _written = writeln!(io::stderr().lock(), "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(args: &[&str]) -> Start {
        Start::from_args(
            std::iter::once("app")
                .chain(args.iter().copied())
                .map(OsString::from),
        )
    }

    #[test]
    fn only_the_first_argument_starts_the_actions() {
        assert!(matches!(start(&[]), Start::App));
        assert!(matches!(start(&["note.md", "actions"]), Start::App));
        assert!(matches!(start(&["--actions"]), Start::Serve));
        assert!(matches!(
            start(&["actions", "list"]),
            Start::Command(Command(Ok(Task::List)))
        ));
    }

    #[test]
    fn the_options_of_run_are_read() {
        let args = [
            "actions",
            "run",
            "import",
            r#"{"a": 1}"#,
            "--file",
            "x=/tmp/x",
            "--client",
            "me",
        ];
        let Start::Command(Command(Ok(Task::Run(request)))) = start(&args) else {
            panic!("not read");
        };
        assert_eq!(request.arguments, json!({"a": 1}));
        assert_eq!(request.files, [("x".to_owned(), PathBuf::from("/tmp/x"))]);
        assert_eq!(request.client, "me");
        for wrong in [
            &["actions", "run"][..],
            &["actions", "run", "a", "[]"],
            &["actions", "run", "a", "--file", "x"],
            &["actions", "run", "a", "--what"],
        ] {
            assert!(
                matches!(start(wrong), Start::Command(Command(Err(_)))),
                "{wrong:?}"
            );
        }
    }
}
