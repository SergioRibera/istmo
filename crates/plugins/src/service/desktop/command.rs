//! Running `systemctl` / `launchctl`.

use std::process::{Command, Stdio};

use crate::service::ServiceControlError;

/// A finished tool run.
#[derive(Debug)]
pub(super) struct Output {
    pub(super) code: Option<i32>,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

impl Output {
    pub(super) const fn success(&self) -> bool {
        matches!(self.code, Some(0))
    }
}

/// A service-manager tool.
#[derive(Debug, Clone, Copy)]
pub(super) struct Tool(pub(super) &'static str);

impl Tool {
    /// Run with `args`, whatever the exit status.
    pub(super) fn output(self, args: &[&str]) -> Result<Output, ServiceControlError> {
        tracing::debug!(target: "istmo.service_control", program = self.0, ?args, "running service manager");
        let output = Command::new(self.0)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| {
                ServiceControlError::Platform(format!("cannot run {}: {err}", self.0))
            })?;
        Ok(Output {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }

    /// The error for a failed run.
    pub(super) fn failure(self, args: &[&str], output: &Output) -> ServiceControlError {
        let code = output
            .code
            .map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"));
        ServiceControlError::Platform(format!(
            "{} {} exited with {code}: {}",
            self.0,
            args.join(" "),
            output.stderr
        ))
    }
}
