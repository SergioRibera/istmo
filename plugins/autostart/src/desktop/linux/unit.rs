//! Keep-alive under the systemd user manager: a service unit in
//! `$XDG_CONFIG_HOME/systemd/user`, wanted by `graphical-session.target`,
//! whose `Restart=` starts the app again after it exits.
//!
//! The unit file is written whole by this module and read back only for
//! the keys it writes (`ExecStart`, `Restart`). Removing it never stops
//! the running app: `disable` drops the start at login, the file goes
//! and `daemon-reload` leaves the running service without a restart
//! policy (`Restart=no`), so a later exit is final.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::desktop::{LaunchCommand, io_error, remove_if_exists, write_atomic};
use crate::{AutostartError, KeepAlive, SUPERVISED_ENV};

/// Suffix of the unit name, `<app id>.istmo-autostart.service`; the
/// launch reason recognises its cgroup by it.
pub(crate) const UNIT_SUFFIX: &str = ".istmo-autostart.service";
/// The target whose start (the desktop session's) starts the unit.
const TARGET: &str = "graphical-session.target";

/// The unit of one app, and how to reach the user manager.
#[derive(Debug, Clone)]
pub(crate) struct UserUnit {
    /// `<units dir>/<name>`.
    path: PathBuf,
    /// `<units dir>/graphical-session.target.wants/<name>`, the link
    /// `systemctl --user enable` makes.
    wanted_by: PathBuf,
    name: String,
    /// `None` when no user manager runs (the file is still removed).
    systemctl: Option<Systemctl>,
}

impl UserUnit {
    pub(crate) fn new(units_dir: &Path, app_id: &str, systemctl: Option<Systemctl>) -> Self {
        let name = format!("{app_id}{UNIT_SUFFIX}");
        Self {
            path: units_dir.join(&name),
            wanted_by: units_dir.join(format!("{TARGET}.wants")).join(&name),
            name,
            systemctl,
        }
    }

    pub(crate) const fn manager(&self) -> Option<&Systemctl> {
        self.systemctl.as_ref()
    }

    pub(crate) fn with_systemctl(mut self, systemctl: Systemctl) -> Self {
        self.systemctl = Some(systemctl);
        self
    }

    /// The unit's text, `None` when it does not exist.
    pub(crate) fn read(&self) -> Result<Option<String>, AutostartError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(io_error("read", &self.path, &err)),
        }
    }

    /// Whether the unit starts with the session (`systemctl --user
    /// enable` made its link; `disable` by the user removes it).
    pub(crate) fn is_wanted(&self) -> bool {
        self.wanted_by.symlink_metadata().is_ok()
    }

    /// Write the unit for `command`, start it with the session and now.
    pub(crate) fn install(
        &self,
        display_name: &str,
        command: &LaunchCommand,
        keep_alive: KeepAlive,
    ) -> Result<(), AutostartError> {
        let Some(systemctl) = &self.systemctl else {
            return Err(AutostartError::Unsupported);
        };
        let text =
            render(display_name, command, keep_alive).ok_or_else(|| non_utf8(&command.program))?;
        write_atomic(&self.path, text.as_bytes()).map_err(|e| io_error("write", &self.path, &e))?;
        systemctl.run(&["daemon-reload"])?;
        systemctl.run(&["enable", &self.name])?;
        // Already running: nothing happens; the new `Restart=` applies
        // after the reload.
        systemctl.run(&["start", &self.name])
    }

    /// Rewrite `ExecStart` of an existing unit.
    pub(crate) fn rewrite(
        &self,
        text: &str,
        command: &LaunchCommand,
    ) -> Result<(), AutostartError> {
        let text = replace_exec_start(text, command).ok_or_else(|| non_utf8(&command.program))?;
        write_atomic(&self.path, text.as_bytes()).map_err(|e| io_error("write", &self.path, &e))?;
        if let Some(systemctl) = &self.systemctl {
            systemctl.run(&["daemon-reload"])?;
        }
        Ok(())
    }

    /// Drop the start with the session and the unit file, leaving a
    /// running app alone. Nothing to do without a unit file.
    pub(crate) fn remove(&self) -> Result<(), AutostartError> {
        if self.read()?.is_none() && !self.is_wanted() {
            return Ok(());
        }
        if let Some(systemctl) = &self.systemctl
            && let Err(err) = systemctl.run(&["disable", &self.name])
        {
            // The link is removed by hand below.
            tracing::debug!(target: "istmo.autostart", %err, "systemctl disable");
        }
        remove_if_exists(&self.wanted_by).map_err(|e| io_error("remove", &self.wanted_by, &e))?;
        remove_if_exists(&self.path).map_err(|e| io_error("remove", &self.path, &e))?;
        if let Some(systemctl) = &self.systemctl {
            systemctl.run(&["daemon-reload"])?;
        }
        Ok(())
    }
}

/// `systemctl --user`, from `PATH` or a given path.
#[derive(Debug, Clone)]
pub(crate) struct Systemctl {
    program: PathBuf,
}

impl Systemctl {
    pub(crate) const fn new(program: PathBuf) -> Self {
        Self { program }
    }

    /// `systemctl` from `PATH` when the user manager runs (its private
    /// socket exists in `$XDG_RUNTIME_DIR`).
    pub(crate) fn detect() -> Option<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
        runtime
            .join("systemd/private")
            .exists()
            .then(|| Self::new(PathBuf::from("systemctl")))
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<(), AutostartError> {
        let output = Command::new(&self.program)
            .arg("--user")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| AutostartError::Backend(format!("run {}: {e}", self.program.display())))?;
        if output.status.success() {
            return Ok(());
        }
        Err(AutostartError::Backend(format!(
            "systemctl --user {}: {}: {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// The unit file for `command`.
pub(crate) fn render(name: &str, command: &LaunchCommand, keep_alive: KeepAlive) -> Option<String> {
    let exec = render_exec(command)?;
    let restart = match keep_alive {
        KeepAlive::Off => "no",
        KeepAlive::OnFailure => "on-failure",
        KeepAlive::Always => "always",
    };
    let description = escape_specifiers(&name.replace(['\n', '\r'], " "));
    // `StartLimitIntervalSec=0`: the supervisor never gives up. No
    // `RestartSteps`: its growing delay follows every restart of the
    // session (it never resets after a long run), so a few kills would
    // leave the app down for a minute each time; a crashing app restarts
    // every two seconds instead.
    Some(format!(
        "# Written by istmo-autostart.\n\
         [Unit]\n\
         Description={description}\n\
         PartOf={TARGET}\n\
         After={TARGET}\n\
         StartLimitIntervalSec=0\n\
         \n\
         [Service]\n\
         Type=exec\n\
         ExecStart={exec}\n\
         Environment={SUPERVISED_ENV}=1\n\
         Restart={restart}\n\
         RestartSec=2\n\
         \n\
         [Install]\n\
         WantedBy={TARGET}\n"
    ))
}

/// The `Restart=` of a unit this module wrote.
pub(crate) fn keep_alive(text: &str) -> KeepAlive {
    match value(text, "Restart") {
        Some("always") => KeepAlive::Always,
        Some("on-failure" | "on-abnormal" | "on-abort") => KeepAlive::OnFailure,
        _ => KeepAlive::Off,
    }
}

/// `ExecStart` split into argv.
pub(crate) fn exec_start(text: &str) -> Option<Vec<String>> {
    value(text, "ExecStart").map(parse_exec)
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().rev().find_map(|line| {
        let (k, v) = line.trim_start().split_once('=')?;
        (k.trim_end() == key).then(|| v.trim())
    })
}

fn replace_exec_start(text: &str, command: &LaunchCommand) -> Option<String> {
    let exec = render_exec(command)?;
    let mut out = String::with_capacity(text.len() + exec.len());
    for line in text.lines() {
        if line
            .trim_start()
            .split_once('=')
            .is_some_and(|(key, _)| key.trim_end() == "ExecStart")
        {
            out.push_str("ExecStart=");
            out.push_str(&exec);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    Some(out)
}

/// Every word double-quoted: `\` and `"` escaped, `%` (specifiers) and
/// `$` (variables) doubled, control characters as C escapes.
fn render_exec(command: &LaunchCommand) -> Option<String> {
    let mut out = String::new();
    for (i, arg) in std::iter::once(command.program.to_str()?)
        .chain(command.args.iter().map(String::as_str))
        .enumerate()
    {
        if i > 0 {
            out.push(' ');
        }
        out.push('"');
        for c in arg.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '%' => out.push_str("%%"),
                '$' => out.push_str("$$"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                _ => out.push(c),
            }
        }
        out.push('"');
    }
    Some(out)
}

/// The words of an `ExecStart` value, as [`render_exec`] writes them
/// (bare words are read too).
fn parse_exec(value: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut chars = value.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let Some(&first) = chars.peek() else {
            break;
        };
        let quoted = first == '"';
        if quoted {
            chars.next();
        }
        let mut arg = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted => break,
                c if !quoted && c.is_whitespace() => break,
                '\\' => match chars.next() {
                    Some('n') => arg.push('\n'),
                    Some('t') => arg.push('\t'),
                    Some('r') => arg.push('\r'),
                    Some(other) => arg.push(other),
                    None => arg.push('\\'),
                },
                '%' | '$' if chars.peek() == Some(&c) => {
                    chars.next();
                    arg.push(c);
                }
                _ => arg.push(c),
            }
        }
        args.push(arg);
    }
    args
}

fn escape_specifiers(raw: &str) -> String {
    raw.replace('%', "%%")
}

fn non_utf8(path: &Path) -> AutostartError {
    AutostartError::Backend(format!("executable path {} is not UTF-8", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(program: &str, args: &[&str]) -> LaunchCommand {
        LaunchCommand {
            program: PathBuf::from(program),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    #[test]
    fn exec_start_round_trips_awkward_arguments() {
        let cmd = command(
            "/home/ana/My Apps/notes",
            &[
                "--autostart",
                "50%",
                "a\"b",
                "c\\d",
                "$HOME",
                "",
                "tab\there",
            ],
        );
        let text = render("Notes", &cmd, KeepAlive::Always).unwrap();
        let mut expected = vec![cmd.program.to_str().unwrap().to_owned()];
        expected.extend(cmd.args.iter().cloned());
        assert_eq!(exec_start(&text).unwrap(), expected);
        assert_eq!(parse_exec("/usr/bin/notes --x"), ["/usr/bin/notes", "--x"]);
    }

    #[test]
    fn unit_names_its_policy_target_and_supervision() {
        let cmd = command("/usr/bin/notes", &["--autostart"]);
        let text = render("Notes 100%\nInjected=1", &cmd, KeepAlive::Always).unwrap();
        assert!(text.contains("Description=Notes 100%% Injected=1\n"));
        assert!(!text.contains("\nInjected=1"));
        assert!(text.contains("\nRestart=always\n"));
        assert!(text.contains("\nRestartSec=2\n"));
        assert!(text.contains("\nWantedBy=graphical-session.target\n"));
        assert!(text.contains("\nPartOf=graphical-session.target\n"));
        assert!(text.contains("\nEnvironment=ISTMO_AUTOSTART_SUPERVISED=1\n"));
        assert!(text.contains("\nExecStart=\"/usr/bin/notes\" \"--autostart\"\n"));
        assert_eq!(keep_alive(&text), KeepAlive::Always);
        let text = render("Notes", &cmd, KeepAlive::OnFailure).unwrap();
        assert!(text.contains("\nRestart=on-failure\n"));
        assert_eq!(keep_alive(&text), KeepAlive::OnFailure);
        assert_eq!(keep_alive("[Service]\nRestart=no\n"), KeepAlive::Off);
    }

    #[test]
    fn replace_exec_start_keeps_every_other_line() {
        let cmd = command("/old/notes", &[]);
        let text = render("Notes", &cmd, KeepAlive::Always).unwrap();
        let out = replace_exec_start(&text, &command("/new/notes", &["--autostart"])).unwrap();
        assert_eq!(exec_start(&out).unwrap(), ["/new/notes", "--autostart"]);
        assert_eq!(
            out.lines()
                .filter(|l| !l.starts_with("ExecStart="))
                .collect::<Vec<_>>(),
            text.lines()
                .filter(|l| !l.starts_with("ExecStart="))
                .collect::<Vec<_>>()
        );
    }
}
